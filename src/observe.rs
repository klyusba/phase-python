//! Seat-legal compact observations built from a viewer-filtered `GameState`.

use std::collections::BTreeMap;

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaType;
use engine::types::player::PlayerId;
use pyo3::prelude::*;
use serde::Serialize;

use crate::{acting_seats, game_is_over, game_winner, player_or_err, to_py};

#[derive(Serialize)]
struct ManaView {
    white: usize,
    blue: usize,
    black: usize,
    red: usize,
    green: usize,
    colorless: usize,
    total: usize,
}

#[derive(Serialize)]
struct PlayerView {
    seat: u8,
    life: i32,
    poison: u32,
    energy: u32,
    hand_count: usize,
    library_count: usize,
    graveyard_count: usize,
    lands_played_this_turn: u8,
    is_eliminated: bool,
    mana: ManaView,
    #[serde(skip_serializing_if = "Option::is_none")]
    hand: Option<Vec<String>>,
    graveyard: Vec<String>,
}

#[derive(Serialize)]
struct PermanentView {
    id: u64,
    name: String,
    controller: u8,
    owner: u8,
    tapped: bool,
    face_down: bool,
    power: Option<i32>,
    toughness: Option<i32>,
    damage: u32,
    summoning_sick: bool,
    counters: BTreeMap<String, u32>,
}

#[derive(Serialize)]
struct StackView {
    id: u64,
    source_id: u64,
    controller: u8,
    kind: String,
    name: String,
}

#[derive(Serialize)]
struct AttackView {
    id: u64,
    defending_player: u8,
    attack_target: AttackTarget,
    blocked: bool,
}

#[derive(Serialize)]
struct BlockView {
    blocker: u64,
    attackers: Vec<u64>,
}

#[derive(Serialize)]
struct CombatView {
    attackers: Vec<AttackView>,
    blockers: Vec<BlockView>,
}

#[derive(Serialize)]
struct CompactObservation<'a> {
    seat: u8,
    acting_seats: Vec<u32>,
    is_over: bool,
    winner: Option<u8>,
    turn: u32,
    phase: String,
    priority_player: u8,
    active_player: u8,
    waiting_for: &'a WaitingFor,
    players: Vec<PlayerView>,
    battlefield: Vec<PermanentView>,
    stack: Vec<StackView>,
    exile: Vec<String>,
    combat: Option<CombatView>,
}

fn object_name(state: &GameState, id: ObjectId) -> String {
    state
        .objects
        .get(&id)
        .map(|object| object.name.clone())
        .unwrap_or_default()
}

fn zone_names(state: &GameState, ids: impl IntoIterator<Item = ObjectId>) -> Vec<String> {
    ids.into_iter()
        .map(|id| object_name(state, id))
        .filter(|name| !name.is_empty())
        .collect()
}

fn mana_view(player: &engine::types::player::Player) -> ManaView {
    let pool = &player.mana_pool;
    ManaView {
        white: pool.count_color(ManaType::White),
        blue: pool.count_color(ManaType::Blue),
        black: pool.count_color(ManaType::Black),
        red: pool.count_color(ManaType::Red),
        green: pool.count_color(ManaType::Green),
        colorless: pool.count_color(ManaType::Colorless),
        total: pool.total(),
    }
}

fn counter_view(object: &engine::game::game_object::GameObject) -> BTreeMap<String, u32> {
    object
        .counters(Reader::Outside)
        .iter()
        .map(|(counter, count)| {
            let key = serde_json::to_value(counter)
                .ok()
                .and_then(|value| value.as_str().map(ToOwned::to_owned))
                .unwrap_or_else(|| format!("{counter:?}"));
            (key, *count)
        })
        .collect()
}

fn permanent_view(object: &engine::game::game_object::GameObject) -> PermanentView {
    PermanentView {
        id: object.id.0,
        name: object.name.clone(),
        controller: object.controller.0,
        owner: object.owner.0,
        tapped: object.tapped,
        face_down: object.face_down,
        power: object.power(Reader::Outside),
        toughness: object.toughness(Reader::Outside),
        damage: object.damage_marked(Reader::Outside),
        summoning_sick: object.summoning_sick,
        counters: counter_view(object),
    }
}

fn stack_kind(kind: &StackEntryKind) -> String {
    match kind {
        StackEntryKind::Spell { .. } => "Spell".to_string(),
        StackEntryKind::ActivatedAbility { .. } => "ActivatedAbility".to_string(),
        StackEntryKind::TriggeredAbility { .. } => "TriggeredAbility".to_string(),
        StackEntryKind::KeywordAction { .. } => "KeywordAction".to_string(),
        StackEntryKind::CombatDamage { .. } => "CombatDamage".to_string(),
    }
}

fn stack_name(state: &GameState, entry: &engine::types::game_state::StackEntry) -> String {
    match &entry.kind {
        StackEntryKind::TriggeredAbility { source_name, .. } if !source_name.is_empty() => {
            source_name.clone()
        }
        _ => object_name(state, entry.source_id),
    }
}

fn combat_view(state: &GameState) -> Option<CombatView> {
    let combat = state.combat.as_ref()?;
    let attackers = combat
        .attackers
        .iter()
        .map(|attacker| AttackView {
            id: attacker.object_id.0,
            defending_player: attacker.defending_player.0,
            attack_target: attacker.attack_target,
            blocked: attacker.blocked,
        })
        .collect();
    let blockers = combat
        .blocker_to_attacker
        .iter()
        .map(|(blocker, attackers)| BlockView {
            blocker: blocker.0,
            attackers: attackers.iter().map(|id| id.0).collect(),
        })
        .collect();
    Some(CombatView {
        attackers,
        blockers,
    })
}

pub fn compact_observation<'py>(
    py: Python<'py>,
    state: &GameState,
    seat: u8,
) -> PyResult<Bound<'py, PyAny>> {
    player_or_err(state, seat)?;
    let filtered = filter_state_for_viewer(state, PlayerId(seat));
    let players = filtered
        .players
        .iter()
        .map(|player| {
            let own = player.id.0 == seat;
            PlayerView {
                seat: player.id.0,
                life: player.life,
                poison: player.poison_counters,
                energy: player.energy,
                hand_count: player.hand.len(),
                library_count: player.library.len(),
                graveyard_count: player.graveyard.len(),
                lands_played_this_turn: player.lands_played_this_turn,
                is_eliminated: player.is_eliminated,
                mana: mana_view(player),
                hand: own.then(|| zone_names(&filtered, player.hand.iter().copied())),
                graveyard: zone_names(&filtered, player.graveyard.iter().copied()),
            }
        })
        .collect();
    let battlefield = filtered
        .battlefield
        .iter()
        .filter_map(|id| filtered.objects.get(id).map(permanent_view))
        .collect();
    let stack = filtered
        .stack
        .iter()
        .map(|entry| StackView {
            id: entry.id.0,
            source_id: entry.source_id.0,
            controller: entry.controller.0,
            kind: stack_kind(&entry.kind),
            name: stack_name(&filtered, entry),
        })
        .collect();
    let payload = CompactObservation {
        seat,
        acting_seats: acting_seats(state),
        is_over: game_is_over(state),
        winner: game_winner(state),
        turn: filtered.turn_number,
        phase: format!("{:?}", filtered.phase),
        priority_player: filtered.priority_player.0,
        active_player: filtered.active_player.0,
        waiting_for: &filtered.waiting_for,
        players,
        battlefield,
        stack,
        exile: zone_names(&filtered, filtered.exile.iter().copied()),
        combat: combat_view(&filtered),
    };
    to_py(py, &payload)
}
