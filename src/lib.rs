#![recursion_limit = "256"]
//! Python bindings for the [phase.rs](https://github.com/phase-rs/phase) rules engine.
//!
//! Load a card database, start a game, list legal actions, and apply one:
//!
//! ```python
//! from phase import Engine
//!
//! engine = Engine.from_path("card-data.json")
//! game = engine.new_game(
//!     player=["Forest"] * 60,
//!     opponent=["Forest"] * 60,
//!     seed=42,
//!     first_player=0,
//! )
//! actions = game.actions()
//! game, result = game.apply(0, actions[0])
//!
//! saved = game.state()
//! resumed = engine.load_game(saved)
//! ```

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use engine::ai_support::{
    candidate_actions_with_probe, legal_actions, legal_actions_for_viewer, FilterPipeline,
};
use engine::database::mtgjson::AtomicCard;
use engine::database::synthesis::{
    build_oracle_face as engine_build_oracle_face,
    build_oracle_face_multi as engine_build_oracle_face_multi,
};
use engine::database::{CardDatabase, ComboTable};
use engine::game::casting::PriorityCastProbe;
use engine::game::coverage::analyze_coverage;
use engine::game::deck_validation::validate_player_deck_for_format;
use engine::game::layers;
use engine::game::visibility::filter_state_for_viewer;
use engine::game::{
    apply, apply_as_current, load_and_hydrate_decks, rehydrate_game_from_card_db,
    resolve_deck_list, start_game, start_game_with_starting_player, DeckList, PlayerDeckList,
};
use engine::types::actions::{GameAction as EngineAction, GameActionKind};
use engine::types::format::{FormatConfig, GameFormat};
use engine::types::game_state::{
    ActionResult as EngineActionResult, GameState, PersistedGameState,
    PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::match_config::MatchConfig;
use engine::types::player::PlayerId;
use phase_ai::combat_ai::{
    choose_attackers_with_targets_with_profile, choose_blockers_with_profile, CombatLookahead,
};
use phase_ai::config::ACCEPTED_DIFFICULTY_LABELS;
use phase_ai::{
    choose_action as ai_choose_action, create_config_for_players,
    evaluate_state as ai_evaluate_state, AiConfig, AiDifficulty, EvalWeightSet, Platform,
};
use pyo3::exceptions::{PyAttributeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyAny, PyBool, PyDict, PyFloat, PyList, PyString, PyTuple};
use pythonize::{depythonize, pythonize};
use rand::rngs::StdRng;
use rand::SeedableRng;
use serde::de::DeserializeOwned;
use serde::Serialize;

mod observe;

fn py_err(message: impl ToString) -> PyErr {
    PyValueError::new_err(message.to_string())
}

pub(crate) fn to_py<'py, T: Serialize>(py: Python<'py>, value: &T) -> PyResult<Bound<'py, PyAny>> {
    pythonize(py, value).map_err(py_err)
}

fn from_py<T: DeserializeOwned>(value: &Bound<'_, PyAny>) -> PyResult<T> {
    depythonize(value).map_err(py_err)
}

fn py_to_json_value(value: &Bound<'_, PyAny>) -> PyResult<serde_json::Value> {
    if value.is_none() {
        return Ok(serde_json::Value::Null);
    }
    if let Ok(boolean) = value.cast::<PyBool>() {
        return Ok(serde_json::Value::Bool(boolean.is_true()));
    }
    if let Ok(integer) = value.extract::<i64>() {
        return Ok(serde_json::Value::Number(integer.into()));
    }
    if let Ok(integer) = value.extract::<u64>() {
        return Ok(serde_json::Value::Number(integer.into()));
    }
    if value.cast::<PyFloat>().is_ok() {
        let number = value.extract::<f64>()?;
        return serde_json::Number::from_f64(number)
            .map(serde_json::Value::Number)
            .ok_or_else(|| py_err("non-finite float cannot be restored"));
    }
    if let Ok(text) = value.cast::<PyString>() {
        return Ok(serde_json::Value::String(text.to_str()?.to_string()));
    }
    if let Ok(list) = value.cast::<PyList>() {
        let mut items = Vec::with_capacity(list.len());
        for item in list.iter() {
            items.push(py_to_json_value(&item)?);
        }
        return Ok(serde_json::Value::Array(items));
    }
    if let Ok(tuple) = value.cast::<PyTuple>() {
        let mut items = Vec::with_capacity(tuple.len());
        for item in tuple.iter() {
            items.push(py_to_json_value(&item)?);
        }
        return Ok(serde_json::Value::Array(items));
    }
    if let Ok(dict) = value.cast::<PyDict>() {
        let mut map = serde_json::Map::new();
        for (key, item) in dict.iter() {
            let key = if let Ok(text) = key.extract::<String>() {
                text
            } else if let Ok(integer) = key.extract::<u64>() {
                integer.to_string()
            } else if let Ok(integer) = key.extract::<i64>() {
                integer.to_string()
            } else {
                return Err(py_err(format!(
                    "object keys must be strings or integers, got {}",
                    key.get_type().name()?
                )));
            };
            map.insert(key, py_to_json_value(&item)?);
        }
        return Ok(serde_json::Value::Object(map));
    }
    Err(py_err(format!(
        "unsupported Python value for restore: {}",
        value.get_type().name()?
    )))
}

fn parse_format(name: &str) -> PyResult<GameFormat> {
    serde_json::from_value(serde_json::Value::String(name.to_string()))
        .map_err(|_| py_err(format!("unknown format {name:?}")))
}

fn parse_difficulty(name: &str) -> PyResult<AiDifficulty> {
    let label = name.trim();
    if ACCEPTED_DIFFICULTY_LABELS
        .iter()
        .any(|accepted| accepted.eq_ignore_ascii_case(label))
    {
        Ok(AiDifficulty::from_label(label))
    } else {
        Err(py_err(format!("unknown difficulty {name:?}")))
    }
}

pub(crate) fn player_or_err(state: &GameState, seat: u8) -> PyResult<()> {
    if (seat as usize) < state.players.len() {
        Ok(())
    } else {
        Err(py_err(format!("unknown player seat {seat}")))
    }
}

fn deck_card_names(deck: &PlayerDeckList) -> impl Iterator<Item = &String> {
    deck.main_deck
        .iter()
        .chain(deck.sideboard.iter())
        .chain(deck.commander.iter())
        .chain(deck.companion.iter())
        .chain(deck.attraction_deck.iter())
        .chain(deck.planar_deck.iter())
        .chain(deck.scheme_deck.iter())
        .chain(deck.contraption_deck.iter())
        .chain(deck.signature_spell.iter())
}

fn unresolved_deck_names(db: &CardDatabase, deck: &PlayerDeckList) -> Vec<String> {
    let mut missing = Vec::new();
    let mut seen = HashSet::new();
    for name in deck_card_names(deck) {
        if db.get_face_by_name(name).is_none() && seen.insert(name.to_ascii_lowercase()) {
            missing.push(name.clone());
        }
    }
    missing
}

fn validate_seat_deck(
    db: &CardDatabase,
    deck: &PlayerDeckList,
    seat: &str,
    format_config: &FormatConfig,
    player_count: usize,
    validate_deck: bool,
) -> Result<(), String> {
    let missing = unresolved_deck_names(db, deck);
    if !missing.is_empty() {
        return Err(format!(
            "{seat} deck contains names the card database cannot resolve: {}",
            missing.join(", ")
        ));
    }
    if validate_deck {
        validate_player_deck_for_format(db, deck.clone(), &[], format_config, None, player_count)
            .map_err(|reasons| {
            format!(
                "{seat} deck is illegal for this format: {}",
                reasons.join("; ")
            )
        })?;
    }
    Ok(())
}

fn dedup_actions(actions: Vec<EngineAction>) -> Vec<EngineAction> {
    let mut unique = Vec::with_capacity(actions.len());
    for action in actions {
        if !unique.contains(&action) {
            unique.push(action);
        }
    }
    unique
}

fn collect_actions(
    state: &GameState,
    seat: Option<u8>,
    include_mana: bool,
) -> PyResult<Vec<EngineAction>> {
    let (flat, grouped) = match seat {
        Some(seat) => {
            player_or_err(state, seat)?;
            let (flat, _, grouped) = legal_actions_for_viewer(state, PlayerId(seat));
            (flat, grouped)
        }
        None => {
            let (flat, _, grouped) = if include_mana {
                engine::ai_support::legal_actions_full(state)
            } else {
                (legal_actions(state), Default::default(), Default::default())
            };
            (flat, grouped)
        }
    };
    let mut actions = flat;
    if include_mana {
        for grouped_actions in grouped.into_values() {
            actions.extend(grouped_actions);
        }
    }
    Ok(dedup_actions(actions))
}

pub(crate) fn acting_seats(state: &GameState) -> Vec<u32> {
    state
        .waiting_for
        .acting_players()
        .into_iter()
        .map(|player| u32::from(player.0))
        .collect()
}

pub(crate) fn game_winner(state: &GameState) -> Option<u8> {
    if let WaitingFor::GameOver { winner } = &state.waiting_for {
        return winner.map(|player| player.0);
    }
    let alive: Vec<u8> = state
        .players
        .iter()
        .filter(|player| !player.is_eliminated)
        .map(|player| player.id.0)
        .collect();
    if state.players.len() >= 2 && alive.len() == 1 {
        Some(alive[0])
    } else {
        None
    }
}

pub(crate) fn game_is_over(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::GameOver { .. }) || game_winner(state).is_some()
}

fn wrap_actions(actions: Vec<EngineAction>) -> Vec<GameAction> {
    actions
        .into_iter()
        .map(|inner| GameAction { inner })
        .collect()
}

fn legal_actions_are_only_pass(state: &GameState) -> bool {
    matches!(
        legal_actions(state).as_slice(),
        [EngineAction::PassPriority]
    )
}

fn pass_priority_can_be_unique(waiting_for: &WaitingFor) -> bool {
    matches!(
        waiting_for,
        WaitingFor::Priority { .. }
            | WaitingFor::ManaPayment { .. }
            | WaitingFor::ManaAbilityManaPayment { .. }
    )
}

fn only_pass_on_priority(state: &GameState, player: PlayerId) -> bool {
    if state.payment_transaction.is_some() {
        return legal_actions_are_only_pass(state);
    }

    let probe = if state.layers_dirty.is_dirty() {
        let mut flushed = state.clone();
        layers::flush_layers(&mut flushed);
        PriorityCastProbe::from_flushed_state(flushed, player)
    } else {
        PriorityCastProbe::new(state, player)
    };
    let prepared = probe.state();
    let pipeline = FilterPipeline::default_pipeline();
    let mut pass_count = 0usize;
    for candidate in candidate_actions_with_probe(prepared, Some(&probe)) {
        if candidate.action.is_mana_ability() {
            continue;
        }
        if !pipeline.accepts_with_probe(prepared, &candidate, Some(&probe)) {
            continue;
        }
        if matches!(candidate.action, EngineAction::PassPriority) {
            pass_count += 1;
            if pass_count > 1 {
                return false;
            }
        } else {
            return false;
        }
    }
    pass_count == 1
}

/// Whether `PassPriority` is the only legal action in `state`.
///
/// Matches `legal_actions(state) == [PassPriority]`, including the two-pass
/// Two-Headed Giant case. Non-priority prompts return immediately unless they
/// can offer `PassPriority` to finish a mana payment. Priority windows stop as
/// soon as any other legal action is found.
fn only_pass_is_legal(state: &GameState) -> bool {
    if !pass_priority_can_be_unique(&state.waiting_for) {
        return false;
    }
    match state.waiting_for {
        WaitingFor::Priority { player } => only_pass_on_priority(state, player),
        _ => legal_actions_are_only_pass(state),
    }
}

fn finish_apply(
    mut state: Box<GameState>,
    mut result: EngineActionResult,
    fast_forward: bool,
) -> PyResult<(Game, ActionResult)> {
    let mut fast_forwarded = 0;
    if fast_forward {
        loop {
            if !only_pass_is_legal(&state) {
                break;
            }

            let actor = state.priority_player;
            let next = apply(&mut state, actor, EngineAction::PassPriority).map_err(py_err)?;
            result.events.extend(next.events);
            result.log_entries.extend(next.log_entries);
            result.waiting_for = next.waiting_for;
            fast_forwarded += 1;
        }
    }

    Ok((
        Game { state },
        ActionResult {
            inner: result,
            fast_forwarded,
        },
    ))
}

/// Attackers currently attacking `player` (or a planeswalker/battle they control).
fn attackers_against(state: &GameState, player: PlayerId) -> Vec<ObjectId> {
    state
        .combat
        .as_ref()
        .map(|combat| {
            combat
                .attackers
                .iter()
                .filter(|attacker| attacker.defending_player == player)
                .map(|attacker| attacker.object_id)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_player_deck(value: &Bound<'_, PyAny>) -> PyResult<PlayerDeckList> {
    if let Ok(names) = value.extract::<Vec<String>>() {
        return Ok(PlayerDeckList {
            main_deck: names,
            ..PlayerDeckList::default()
        });
    }
    from_py(value)
}

#[allow(clippy::too_many_arguments)]
fn start_match(
    db: &CardDatabase,
    player: PlayerDeckList,
    opponent: PlayerDeckList,
    extra_players: Vec<PlayerDeckList>,
    seed: u64,
    format_config: FormatConfig,
    match_config: MatchConfig,
    first_player: Option<u8>,
    validate_deck: bool,
) -> Result<Box<GameState>, String> {
    let player_count = 2 + extra_players.len();
    if player_count > u8::MAX as usize {
        return Err("too many players".to_string());
    }
    let player_count_u8 = player_count as u8;
    format_config.validate_for_player_count(player_count_u8)?;
    format_config.reject_unimplemented_range_of_influence()?;

    validate_seat_deck(
        db,
        &player,
        "player",
        &format_config,
        player_count,
        validate_deck,
    )?;
    validate_seat_deck(
        db,
        &opponent,
        "opponent",
        &format_config,
        player_count,
        validate_deck,
    )?;
    for (index, extra) in extra_players.iter().enumerate() {
        validate_seat_deck(
            db,
            extra,
            &format!("extra player {index}"),
            &format_config,
            player_count,
            validate_deck,
        )?;
    }

    let deck_list = DeckList {
        player,
        opponent,
        ai_decks: extra_players,
        ..DeckList::default()
    };

    let mut state = GameState::new(format_config, player_count_u8, seed);
    state.set_match_config(match_config);

    let payload = resolve_deck_list(db, &ComboTable::default(), &deck_list);
    load_and_hydrate_decks(&mut state, &payload, Some(db));
    state.all_card_names = db.card_names().into();

    let empty_seats: Vec<u8> = state
        .players
        .iter()
        .filter(|player| player.library.is_empty())
        .map(|player| player.id.0)
        .collect();
    if !empty_seats.is_empty() {
        return Err(format!(
            "empty library after deck load for seat(s) {empty_seats:?}; \
             pass main_deck names the card database can resolve for every seat"
        ));
    }

    match first_player {
        Some(seat) => {
            start_game_with_starting_player(&mut state, PlayerId(seat));
        }
        None => {
            start_game(&mut state);
        }
    }

    Ok(Box::new(state))
}

fn snapshot_state(state: &mut GameState) -> PersistedGameState {
    state.capture_rng_word_pos();
    PersistedGameState::capture(state.clone())
}

fn restore_match(
    db: &CardDatabase,
    serialized: serde_json::Value,
) -> Result<Box<GameState>, String> {
    let persisted = serde_json::from_value::<PersistedGameState>(serialized)
        .map_err(|error| format!("failed to deserialize GameState: {error}"))?;
    let prepared = persisted
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .map_err(|error| format!("failed to restore GameState: {error}"))?;
    let state = prepared
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db(state, db);
            Ok(())
        })
        .map_err(|error| format!("failed to restore GameState: {error}"))?;
    Ok(Box::new(state))
}

fn parse_state_value(value: &Bound<'_, PyAny>) -> PyResult<serde_json::Value> {
    if let Ok(json) = value.extract::<String>() {
        return serde_json::from_str(&json).map_err(py_err);
    }
    py_to_json_value(value)
}

fn action_kind(action: &EngineAction) -> String {
    format!("{:?}", GameActionKind::from(action))
}

fn action_json(action: &EngineAction) -> PyResult<serde_json::Value> {
    serde_json::to_value(action).map_err(py_err)
}

/// Tagged-union payload (`data`), or `Null` for unit variants such as `PassPriority`.
fn action_data_json(action: &EngineAction) -> PyResult<serde_json::Value> {
    Ok(match action_json(action)? {
        serde_json::Value::Object(mut map) => map.remove("data").unwrap_or(serde_json::Value::Null),
        other => other,
    })
}

fn action_data_py<'py>(py: Python<'py>, action: &EngineAction) -> PyResult<Bound<'py, PyAny>> {
    let tagged = to_py(py, action)?;
    let dict = tagged.cast::<PyDict>()?;
    match dict.get_item("data")? {
        Some(data) => Ok(data),
        None => Ok(py.None().into_bound(py)),
    }
}

#[derive(Serialize)]
struct ObservationPayload {
    seat: u8,
    acting_seats: Vec<u32>,
    is_over: bool,
    winner: Option<u8>,
    turn: u32,
    phase: String,
    waiting_for: WaitingFor,
    priority_player: u8,
    state: GameState,
}

/// Build a `CardFace` from MTGJSON atomic card data.
///
/// `mtgjson` should be a dict matching the engine `AtomicCard` shape
/// (`name`, `mana_cost`, `types`, `text`, `layout`, etc.).
/// `oracle_id` is an optional Scryfall oracle ID.
#[pyfunction]
pub fn build_oracle_face(
    mtgjson: Bound<'_, PyAny>,
    oracle_id: Option<String>,
) -> PyResult<Bound<'_, PyAny>> {
    let atomic: AtomicCard = from_py(&mtgjson)?;
    let face = engine_build_oracle_face(&atomic, oracle_id);
    to_py(mtgjson.py(), &face)
}

/// Build a `CardFace` for a multi-face card, skipping MTGJSON keywords.
///
/// See [`build_oracle_face`] for parameter details.
#[pyfunction]
pub fn build_oracle_face_multi(
    mtgjson: Bound<'_, PyAny>,
    oracle_id: Option<String>,
) -> PyResult<Bound<'_, PyAny>> {
    let atomic: AtomicCard = from_py(&mtgjson)?;
    let face = engine_build_oracle_face_multi(&atomic, oracle_id);
    to_py(mtgjson.py(), &face)
}

/// Loaded card database used to create games.
#[pyclass(module = "phase")]
struct Engine {
    db: Arc<CardDatabase>,
}

#[pymethods]
impl Engine {
    /// Load a `card-data.json` export from disk.
    #[staticmethod]
    fn from_path(path: PathBuf) -> PyResult<Self> {
        let db = CardDatabase::from_export(&path).map_err(py_err)?;
        Ok(Self { db: Arc::new(db) })
    }

    /// Load a `card-data.json` export from a JSON string.
    #[staticmethod]
    fn from_json(json: &str) -> PyResult<Self> {
        let db = CardDatabase::from_json_str(json).map_err(py_err)?;
        Ok(Self { db: Arc::new(db) })
    }

    /// Number of card faces in the loaded database.
    fn card_count(&self) -> usize {
        self.db.card_count()
    }

    /// Per-card coverage results for the loaded card database.
    ///
    /// Returns `CoverageSummary.cards`: a list of `CardCoverageResult` dicts.
    fn get_card_coverage<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &analyze_coverage(&self.db).cards)
    }

    /// Start a match and return a live [`Game`].
    ///
    /// `player` / `opponent` / `extra_players` may be a list of card names
    /// (treated as the main deck) or a dict matching the engine `PlayerDeckList`
    /// (`main_deck`, `sideboard`, `commander`, ...).
    ///
    /// Unresolved card names always raise `ValueError`. Format deckbuilding
    /// rules are not enforced unless `validate_deck=Ture`.
    #[pyo3(signature = (
        player,
        opponent,
        *,
        extra_players = None,
        seed = 42,
        format = "Standard",
        format_config = None,
        match_config = None,
        first_player = None,
        validate_deck = false
    ))]
    #[allow(clippy::too_many_arguments)]
    fn new_game(
        &self,
        player: Bound<'_, PyAny>,
        opponent: Bound<'_, PyAny>,
        extra_players: Option<Vec<Bound<'_, PyAny>>>,
        seed: u64,
        format: &str,
        format_config: Option<Bound<'_, PyAny>>,
        match_config: Option<Bound<'_, PyAny>>,
        first_player: Option<u8>,
        validate_deck: bool,
    ) -> PyResult<Game> {
        let player = parse_player_deck(&player)?;
        let opponent = parse_player_deck(&opponent)?;
        let extra_players = extra_players
            .unwrap_or_default()
            .iter()
            .map(parse_player_deck)
            .collect::<PyResult<Vec<_>>>()?;
        let format_config: FormatConfig = match format_config {
            Some(value) => from_py(&value)?,
            None => FormatConfig::for_format(parse_format(format)?).map_err(py_err)?,
        };
        let match_config = match match_config {
            Some(value) => from_py(&value)?,
            None => MatchConfig::default(),
        };
        let state = start_match(
            &self.db,
            player,
            opponent,
            extra_players,
            seed,
            format_config,
            match_config,
            first_player,
            validate_deck,
        )
        .map_err(py_err)?;
        Ok(Game { state })
    }

    /// Resume a game from a previously exported state.
    ///
    /// `state` may be the dict returned by [`Game::state`], a JSON string of
    /// that dict, or a WASM `TrustedGameStateEnvelope` (`{"state": ...}`).
    fn load_game(&self, state: Bound<'_, PyAny>) -> PyResult<Game> {
        let serialized = parse_state_value(&state)?;
        let state = restore_match(&self.db, serialized).map_err(py_err)?;
        Ok(Game { state })
    }
}

/// An engine `GameAction`. Returned by [`Game::actions`] and accepted by [`Game::apply`].
#[pyclass(name = "GameAction", module = "phase", frozen, from_py_object)]
#[derive(Clone)]
struct GameAction {
    inner: EngineAction,
}

#[pymethods]
impl GameAction {
    /// Build from the tagged JSON dict (`{"type": "...", "data": ...}`).
    #[staticmethod]
    fn from_dict(value: Bound<'_, PyAny>) -> PyResult<Self> {
        Ok(Self {
            inner: from_py(&value)?,
        })
    }

    /// Variant name, e.g. `"MulliganDecision"` or `"PassPriority"`.
    #[getter]
    fn kind(&self) -> String {
        action_kind(&self.inner)
    }

    /// Variant payload as a dict (or `None` for unit variants).
    ///
    /// Field names match the engine `GameAction` serde shape, so a `PlayLand`
    /// action exposes `{"object_id": ..., "card_id": ...}`. The same keys are
    /// also available as attributes (`action.object_id`) for debugger inspection.
    #[getter]
    fn data<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        action_data_py(py, &self.inner)
    }

    /// Flattened view of `kind` plus payload fields. Debuggers that inspect
    /// `__dict__` use this instead of the native `EngineAction` layout.
    #[getter]
    fn __dict__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let dict = PyDict::new(py);
        dict.set_item("kind", action_kind(&self.inner))?;
        let data = action_data_py(py, &self.inner)?;
        if let Ok(payload) = data.cast::<PyDict>() {
            for (key, value) in payload.iter() {
                dict.set_item(key, value)?;
            }
        } else if !data.is_none() {
            dict.set_item("data", data)?;
        }
        Ok(dict)
    }

    /// Tagged dict matching the engine `GameAction` serde shape.
    fn to_dict<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &self.inner)
    }

    fn __getattr__<'py>(&self, py: Python<'py>, name: &str) -> PyResult<Bound<'py, PyAny>> {
        if !name.starts_with('_') {
            let data = action_data_py(py, &self.inner)?;
            if let Ok(payload) = data.cast::<PyDict>() {
                if let Some(value) = payload.get_item(name)? {
                    return Ok(value);
                }
            }
        }
        Err(PyAttributeError::new_err(format!(
            "'GameAction' object has no attribute '{name}'"
        )))
    }

    fn __dir__<'py>(&self, py: Python<'py>) -> PyResult<Vec<String>> {
        let mut names = vec![
            "kind".to_string(),
            "data".to_string(),
            "from_dict".to_string(),
            "to_dict".to_string(),
        ];
        let data = action_data_py(py, &self.inner)?;
        if let Ok(payload) = data.cast::<PyDict>() {
            for key in payload.keys().iter() {
                names.push(key.extract()?);
            }
        }
        names.sort();
        names.dedup();
        Ok(names)
    }

    fn __repr__(&self) -> String {
        let kind = action_kind(&self.inner);
        match action_data_json(&self.inner) {
            Ok(serde_json::Value::Null) => format!("GameAction({kind})"),
            Ok(data) => format!("GameAction({kind}, {data})"),
            Err(_) => format!("GameAction({kind})"),
        }
    }

    fn __eq__(&self, other: &Bound<'_, PyAny>) -> bool {
        other
            .extract::<PyRef<'_, GameAction>>()
            .map(|other| other.inner == self.inner)
            .unwrap_or(false)
    }

    fn __hash__(&self) -> isize {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        match serde_json::to_vec(&self.inner) {
            Ok(bytes) => bytes.hash(&mut hasher),
            Err(_) => format!("{:?}", self.inner).hash(&mut hasher),
        }
        hasher.finish() as isize
    }
}

/// Native result of applying one or more actions.
///
/// Event and prompt values are converted only when their getters are read.
#[pyclass(name = "ActionResult", module = "phase", frozen)]
struct ActionResult {
    inner: EngineActionResult,
    fast_forwarded: usize,
}

#[pymethods]
impl ActionResult {
    /// Events emitted by the requested action and any fast-forwarded passes.
    #[getter]
    fn events<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &self.inner.events)
    }

    /// Prompt active after all actions represented by this result.
    #[getter]
    fn waiting_for<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &self.inner.waiting_for)
    }

    /// Game log entries emitted by the represented actions.
    #[getter]
    fn log_entries<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &self.inner.log_entries)
    }

    /// Number of automatic `PassPriority` actions applied after the requested action.
    #[getter]
    fn fast_forwarded(&self) -> usize {
        self.fast_forwarded
    }

    /// Convert to the engine's JSON-compatible result shape.
    fn to_dict<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &self.inner)
    }

    fn __repr__(&self) -> String {
        format!(
            "ActionResult(events={}, log_entries={}, fast_forwarded={})",
            self.inner.events.len(),
            self.inner.log_entries.len(),
            self.fast_forwarded
        )
    }
}

/// A started game: inspect legal actions, apply one, and read state.
#[pyclass(module = "phase")]
struct Game {
    state: Box<GameState>,
}

#[pymethods]
impl Game {
    /// Legal actions for the current decision.
    ///
    /// When `seat` is omitted, returns the engine's flat action list for the
    /// current prompt, with duplicate simultaneous-decision entries removed.
    /// Pass `seat` to get that viewer's legal actions, which is required when
    /// more than one seat may act. Mana abilities are omitted unless
    /// `include_mana=True`.
    #[pyo3(signature = (seat = None, *, include_mana = false))]
    fn actions(&self, seat: Option<u8>, include_mana: bool) -> PyResult<Vec<GameAction>> {
        Ok(wrap_actions(collect_actions(
            &self.state,
            seat,
            include_mana,
        )?))
    }

    /// Apply `action` as `actor` (seat index).
    ///
    /// Clones this game, mutates the clone, and returns `(new_game, result)`.
    /// The receiver is left unchanged.
    ///
    /// `action` should be a [`GameAction`] from [`Game::actions`] (or
    /// [`GameAction::from_dict`]).
    #[pyo3(signature = (actor, action, *, fast_forward = false))]
    fn apply(
        &self,
        actor: u8,
        action: GameAction,
        fast_forward: bool,
    ) -> PyResult<(Game, ActionResult)> {
        let mut state = self.state.clone();
        let result = apply(&mut state, PlayerId(actor), action.inner).map_err(py_err)?;
        finish_apply(state, result, fast_forward)
    }

    /// Apply `action` as the single currently authorized seat.
    ///
    /// Raises `ValueError` when the game is over or more than one seat may act.
    /// Use [`Game::apply`] with an explicit seat for simultaneous decisions.
    #[pyo3(signature = (action, *, fast_forward = false))]
    fn apply_current(
        &self,
        action: GameAction,
        fast_forward: bool,
    ) -> PyResult<(Game, ActionResult)> {
        let seats = acting_seats(&self.state);
        if seats.len() != 1 {
            return Err(py_err(format!(
                "apply_current requires exactly one acting seat, got {seats:?}"
            )));
        }
        let mut state = self.state.clone();
        let result = apply_as_current(&mut state, action.inner).map_err(py_err)?;
        finish_apply(state, result, fast_forward)
    }

    /// Independent clone of this game. Prefer this over `state()` / `load_game`.
    fn clone(&self) -> Game {
        Game {
            state: self.state.clone(),
        }
    }

    /// Seats currently authorized to submit an action.
    fn acting_seats(&self) -> Vec<u32> {
        acting_seats(&self.state)
    }

    /// Whether the match has a winner or reached `GameOver`.
    fn is_over(&self) -> bool {
        game_is_over(&self.state)
    }

    /// Winning seat, or `None` if the game is unfinished or a draw.
    fn winner(&self) -> Option<u8> {
        game_winner(&self.state)
    }

    /// Seat-filtered observation for training and play.
    ///
    /// Hidden zones the seat cannot see are redacted. The trusted accessors
    /// (`state`, `player`, `hand`, `object`) still expose the full game.
    fn observation<'py>(&self, py: Python<'py>, seat: u8) -> PyResult<Bound<'py, PyAny>> {
        player_or_err(&self.state, seat)?;
        let filtered = filter_state_for_viewer(&self.state, PlayerId(seat));
        let payload = ObservationPayload {
            seat,
            acting_seats: acting_seats(&self.state),
            is_over: game_is_over(&self.state),
            winner: game_winner(&self.state),
            turn: self.state.turn_number,
            phase: format!("{:?}", self.state.phase),
            waiting_for: filtered.waiting_for.clone(),
            priority_player: self.state.priority_player.0,
            state: filtered,
        };
        to_py(py, &payload)
    }

    /// Compact seat-legal observation for bots.
    ///
    /// Built in Rust from the viewer-filtered state. Includes public zones,
    /// own hand names, mana, stack, combat, and the current prompt.
    fn compact_observation<'py>(&self, py: Python<'py>, seat: u8) -> PyResult<Bound<'py, PyAny>> {
        observe::compact_observation(py, &self.state, seat)
    }

    /// Full persisted `GameState` as a Python dict (same serde shape as WASM export).
    ///
    /// This snapshot is trusted and omniscient: it includes hidden zones and
    /// library order. Use [`Game::observation`] for a seat-legal view.
    /// Pass the result to [`Engine::load_game`] to resume from this snapshot.
    fn state<'py>(&mut self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &snapshot_state(&mut self.state))
    }

    /// Current `waiting_for` prompt.
    fn waiting_for<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &self.state.waiting_for)
    }

    /// Seat that currently holds priority, if any.
    fn priority_player(&self) -> u8 {
        self.state.priority_player.0
    }

    /// Current turn number.
    #[getter]
    fn turn(&self) -> u32 {
        self.state.turn_number
    }

    /// Current phase name.
    #[getter]
    fn phase(&self) -> String {
        format!("{:?}", self.state.phase)
    }

    /// Trusted player state for `seat`, including hidden hand and library order.
    ///
    /// This is an omniscient debug accessor. Training code should use
    /// [`Game::observation`].
    fn player<'py>(&self, py: Python<'py>, seat: u8) -> PyResult<Bound<'py, PyAny>> {
        let player = self
            .state
            .players
            .get(seat as usize)
            .ok_or_else(|| py_err(format!("unknown player seat {seat}")))?;
        to_py(py, player)
    }

    /// Trusted battlefield objects, including identities hidden from a seat.
    fn battlefield<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let objects: Vec<_> = self
            .state
            .battlefield
            .iter()
            .filter_map(|id| self.state.objects.get(id))
            .collect();
        to_py(py, &objects)
    }

    /// Trusted objects in `seat`'s hand, including an opponent's hidden cards.
    fn hand<'py>(&self, py: Python<'py>, seat: u8) -> PyResult<Bound<'py, PyAny>> {
        // TODO expose Card class and return list of Cards
        let player = self
            .state
            .players
            .get(seat as usize)
            .ok_or_else(|| py_err(format!("unknown player seat {seat}")))?;
        let objects: Vec<_> = player
            .hand
            .iter()
            .filter_map(|id| self.state.objects.get(id))
            .collect();
        to_py(py, &objects)
    }

    /// Objects in `seat`'s graveyard.
    fn graveyard<'py>(&self, py: Python<'py>, seat: u8) -> PyResult<Bound<'py, PyAny>> {
        let player = self
            .state
            .players
            .get(seat as usize)
            .ok_or_else(|| py_err(format!("unknown player seat {seat}")))?;
        let objects: Vec<_> = player
            .graveyard
            .iter()
            .filter_map(|id| self.state.objects.get(id))
            .collect();
        to_py(py, &objects)
    }

    /// Objects in exile.
    fn exile<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let objects: Vec<_> = self
            .state
            .exile
            .iter()
            .filter_map(|id| self.state.objects.get(id))
            .collect();
        to_py(py, &objects)
    }

    /// Current stack entries.
    fn stack<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &self.state.stack)
    }

    /// Trusted lookup of one game object by numeric ID, including hidden zones.
    fn object<'py>(&self, py: Python<'py>, object_id: u64) -> PyResult<Bound<'py, PyAny>> {
        let object = self
            .state
            .objects
            .get(&ObjectId(object_id))
            .ok_or_else(|| py_err(format!("unknown object id {object_id}")))?;
        to_py(py, object)
    }

    fn __repr__(&self) -> String {
        format!(
            "Game(turn={}, phase={:?}, priority={})",
            self.state.turn_number, self.state.phase, self.state.priority_player.0
        )
    }
}

/// phase-ai decision maker for a fixed difficulty preset.
#[pyclass(module = "phase")]
struct Agent {
    difficulty: AiDifficulty,
}

impl Agent {
    fn config_for(&self, game: &Game) -> AiConfig {
        let player_count = u8::try_from(game.state.players.len()).unwrap_or(u8::MAX);
        create_config_for_players(self.difficulty, Platform::Native, player_count)
    }
}

#[pymethods]
impl Agent {
    /// Create an agent for `difficulty` (`"VeryEasy"`, `"Easy"`, `"Medium"`,
    /// `"Hard"`, `"VeryHard"`, `"CEDH"`).
    #[new]
    #[pyo3(signature = (difficulty = "Medium"))]
    fn new(difficulty: &str) -> PyResult<Self> {
        Ok(Self {
            difficulty: parse_difficulty(difficulty)?,
        })
    }

    /// Choose an action for `actor` using the phase-ai search / heuristics.
    ///
    /// `seed` is used only for this choice (default: the game's `rng_seed`).
    #[pyo3(signature = (game, actor, *, seed = None))]
    fn choose_action(
        &self,
        py: Python<'_>,
        game: &Game,
        actor: u8,
        seed: Option<u64>,
    ) -> PyResult<Option<GameAction>> {
        player_or_err(&game.state, actor)?;
        let config = self.config_for(game);
        let rng_seed = seed.unwrap_or(game.state.rng_seed);
        let action = py.detach(|| {
            let mut rng = StdRng::seed_from_u64(rng_seed);
            ai_choose_action(&game.state, PlayerId(actor), &config, &mut rng)
        });
        Ok(action.map(|inner| GameAction { inner }))
    }

    /// Choose attackers for `actor` (object IDs).
    fn choose_attackers(&self, game: &Game, actor: u8) -> PyResult<Vec<u64>> {
        player_or_err(&game.state, actor)?;
        let config = self.config_for(game);
        Ok(choose_attackers_with_targets_with_profile(
            &game.state,
            PlayerId(actor),
            &config.profile,
            CombatLookahead::from_config(&config),
            None,
            None,
            None,
        )
        .into_iter()
        .map(|(id, _)| id.0)
        .collect())
    }

    /// Choose blocker assignments for `actor`.
    ///
    /// Attackers are taken from the current combat state (creatures attacking
    /// this seat or a planeswalker/battle they control). Returns
    /// `(blocker_id, attacker_id)` pairs.
    fn choose_blockers(&self, game: &Game, actor: u8) -> PyResult<Vec<(u64, u64)>> {
        player_or_err(&game.state, actor)?;
        let config = self.config_for(game);
        let player = PlayerId(actor);
        let attacker_ids = attackers_against(&game.state, player);
        Ok(
            choose_blockers_with_profile(&game.state, player, &attacker_ids, &config.profile, None)
                .into_iter()
                .map(|(blocker, attacker)| (blocker.0, attacker.0))
                .collect(),
        )
    }

    /// Heuristic board evaluation from `seat`'s perspective (higher is better).
    fn evaluate_state(&self, game: &Game, seat: u8) -> PyResult<f64> {
        player_or_err(&game.state, seat)?;
        let weight_set = EvalWeightSet::learned();
        let weights = weight_set.for_turn(game.state.turn_number);
        Ok(ai_evaluate_state(&game.state, PlayerId(seat), weights))
    }

    fn __repr__(&self) -> String {
        format!("Agent(difficulty={:?})", self.difficulty)
    }
}

/// Python bindings for the phase.rs Magic: The Gathering rules engine.
// Declared as an inline module because introspection (and therefore stub
// generation) does not cover function-style `#[pymodule]` declarations.
#[pymodule]
mod _phase {
    #[pymodule_export]
    use super::{
        build_oracle_face, build_oracle_face_multi, ActionResult, Agent, Engine, Game, GameAction,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forest_db() -> CardDatabase {
        CardDatabase::from_json_str(include_str!("../tests/fixtures/forest.json"))
            .expect("forest fixture parses")
    }

    fn sixty_forests() -> PlayerDeckList {
        PlayerDeckList {
            main_deck: vec!["Forest".to_string(); 60],
            ..PlayerDeckList::default()
        }
    }

    #[test]
    fn new_game_lists_and_applies_actions() {
        let db = forest_db();
        let mut state = start_match(
            &db,
            sixty_forests(),
            sixty_forests(),
            Vec::new(),
            1,
            FormatConfig::standard(),
            MatchConfig::default(),
            Some(0),
            true,
        )
        .expect("forest game starts");

        let actions = legal_actions(&state);
        assert!(
            !actions.is_empty(),
            "started game should expose at least one action"
        );

        let first = actions[0].clone();
        apply(&mut state, PlayerId(0), first).expect("first legal action applies");
    }

    #[test]
    fn load_game_resumes_from_exported_state() {
        let db = forest_db();
        let mut state = start_match(
            &db,
            sixty_forests(),
            sixty_forests(),
            Vec::new(),
            1,
            FormatConfig::standard(),
            MatchConfig::default(),
            Some(0),
            true,
        )
        .expect("forest game starts");
        let first = legal_actions(&state)[0].clone();
        apply(&mut state, PlayerId(0), first).expect("first legal action applies");

        let snapshot = serde_json::to_value(snapshot_state(&mut state)).expect("state serializes");
        let restored = restore_match(&db, snapshot).expect("state restores");

        assert_eq!(restored.turn_number, state.turn_number);
        assert_eq!(restored.priority_player, state.priority_player);
        assert_eq!(restored.waiting_for, state.waiting_for);
        assert_eq!(legal_actions(&restored), legal_actions(&state));
    }

    #[test]
    fn action_data_json_exposes_variant_payload() {
        assert_eq!(
            action_data_json(&EngineAction::PassPriority).unwrap(),
            serde_json::Value::Null
        );

        let play_land = EngineAction::PlayLand {
            object_id: ObjectId(99),
            card_id: engine::types::identifiers::CardId(42),
        };
        let data = action_data_json(&play_land).unwrap();
        assert_eq!(data["object_id"], 99);
        assert_eq!(data["card_id"], 42);
    }

    #[test]
    fn ai_helpers_run_on_started_game() {
        let db = forest_db();
        let state = start_match(
            &db,
            sixty_forests(),
            sixty_forests(),
            Vec::new(),
            1,
            FormatConfig::standard(),
            MatchConfig::default(),
            Some(0),
            true,
        )
        .expect("forest game starts");

        let config = create_config_for_players(AiDifficulty::Easy, Platform::Native, 2);
        let mut rng = StdRng::seed_from_u64(1);
        let action = ai_choose_action(&state, PlayerId(0), &config, &mut rng);
        assert!(action.is_some(), "AI should pick an action at game start");

        let weight_set = EvalWeightSet::learned();
        let score = ai_evaluate_state(&state, PlayerId(0), weight_set.for_turn(state.turn_number));
        assert!(score.is_finite());

        let _ = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &config.profile,
            CombatLookahead::from_config(&config),
            None,
            None,
            None,
        );
        let attacker_ids = attackers_against(&state, PlayerId(0));
        let blockers =
            choose_blockers_with_profile(&state, PlayerId(0), &attacker_ids, &config.profile, None);
        assert!(blockers.is_empty());
    }

    #[test]
    fn unknown_card_names_are_rejected() {
        let db = forest_db();
        let mut deck = sixty_forests();
        deck.main_deck[0] = "NotACard".to_string();
        let error = start_match(
            &db,
            deck,
            sixty_forests(),
            Vec::new(),
            1,
            FormatConfig::standard(),
            MatchConfig::default(),
            Some(0),
            true,
        )
        .expect_err("unknown names must fail closed");
        assert!(error.contains("NotACard"), "{error}");
    }

    #[test]
    fn short_standard_decks_are_rejected() {
        let db = forest_db();
        let short = PlayerDeckList {
            main_deck: vec!["Forest".to_string(); 7],
            ..PlayerDeckList::default()
        };
        let error = start_match(
            &db,
            short.clone(),
            short,
            Vec::new(),
            1,
            FormatConfig::standard(),
            MatchConfig::default(),
            Some(0),
            true,
        )
        .expect_err("short decks must fail format validation");
        assert!(
            error.contains("illegal for this format"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn opening_actions_are_deduplicated() {
        let db = forest_db();
        let state = start_match(
            &db,
            sixty_forests(),
            sixty_forests(),
            Vec::new(),
            1,
            FormatConfig::standard(),
            MatchConfig::default(),
            Some(0),
            true,
        )
        .expect("forest game starts");
        let actions = dedup_actions(legal_actions(&state));
        let unique: HashSet<String> = actions
            .iter()
            .map(|action| serde_json::to_string(action).unwrap())
            .collect();
        assert_eq!(unique.len(), actions.len());
        assert_eq!(acting_seats(&state), vec![0, 1]);
        assert!(!game_is_over(&state));
    }

    #[test]
    fn only_pass_is_legal_matches_legal_actions() {
        let db = forest_db();
        let mut state = start_match(
            &db,
            sixty_forests(),
            sixty_forests(),
            Vec::new(),
            1,
            FormatConfig::standard(),
            MatchConfig::default(),
            Some(0),
            true,
        )
        .expect("forest game starts");

        for _ in 0..80 {
            let expected = matches!(
                legal_actions(&state).as_slice(),
                [EngineAction::PassPriority]
            );
            assert_eq!(
                only_pass_is_legal(&state),
                expected,
                "helper drifted from legal_actions at {:?}",
                state.waiting_for
            );
            if game_is_over(&state) {
                break;
            }
            let actions = legal_actions(&state);
            if actions.is_empty() {
                break;
            }
            let actor = state.priority_player;
            apply(&mut state, actor, actions[0].clone()).expect("first legal action applies");
        }
    }
}
