"""
Python bindings for the phase.rs Magic: The Gathering rules engine.
"""

from collections.abc import Sequence
from os import PathLike
from typing import Any, final

@final
class ActionResult:
    """
    Native result of applying one or more actions.
    
    Event and prompt values are converted only when their getters are read.
    """
    def __repr__(self, /) -> str: ...
    @property
    def events(self, /) -> Any:
        """
        Events emitted by the requested action and any fast-forwarded passes.
        """
    @property
    def fast_forwarded(self, /) -> int:
        """
        Number of automatic `PassPriority` actions applied after the requested action.
        """
    @property
    def log_entries(self, /) -> Any:
        """
        Game log entries emitted by the represented actions.
        """
    def to_dict(self, /) -> Any:
        """
        Convert to the engine's JSON-compatible result shape.
        """
    @property
    def waiting_for(self, /) -> Any:
        """
        Prompt active after all actions represented by this result.
        """

@final
class Agent:
    """
    phase-ai decision maker for a fixed difficulty preset.
    """
    def __new__(cls, /, difficulty: str = "Medium") -> Agent:
        """
        Create an agent for `difficulty` (`"VeryEasy"`, `"Easy"`, `"Medium"`,
        `"Hard"`, `"VeryHard"`, `"CEDH"`).
        """
    def __repr__(self, /) -> str: ...
    def choose_action(self, /, game: Game, actor: int, *, seed: int |None = None) -> GameAction |None:
        """
        Choose an action for `actor` using the phase-ai search / heuristics.
        
        `seed` is used only for this choice (default: the game's `rng_seed`).
        """
    def choose_attackers(self, /, game: Game, actor: int) -> list[int]:
        """
        Choose attackers for `actor` (object IDs).
        """
    def choose_blockers(self, /, game: Game, actor: int) -> list[tuple[int, int]]:
        """
        Choose blocker assignments for `actor`.
        
        Attackers are taken from the current combat state (creatures attacking
        this seat or a planeswalker/battle they control). Returns
        `(blocker_id, attacker_id)` pairs.
        """
    def evaluate_state(self, /, game: Game, seat: int) -> float:
        """
        Heuristic board evaluation from `seat`'s perspective (higher is better).
        """

@final
class Engine:
    """
    Loaded card database used to create games.
    """
    def card_count(self, /) -> int:
        """
        Number of card faces in the loaded database.
        """
    @staticmethod
    def from_json(json: str) -> Engine:
        """
        Load a `card-data.json` export from a JSON string.
        """
    @staticmethod
    def from_path(path: str |PathLike[str]) -> Engine:
        """
        Load a `card-data.json` export from disk.
        """
    def get_card_coverage(self, /) -> Any:
        """
        Per-card coverage results for the loaded card database.
        
        Returns `CoverageSummary.cards`: a list of `CardCoverageResult` dicts.
        """
    def load_game(self, /, state: Any) -> Game:
        """
        Resume a game from a previously exported state.
        
        `state` may be the dict returned by [`Game::state`], a JSON string of
        that dict, or a WASM `TrustedGameStateEnvelope` (`{"state": ...}`).
        """
    def new_game(self, /, player: Any, opponent: Any, *, extra_players: Sequence[Any] |None = None, seed: int = 42, format: str = "Standard", format_config: Any |None = None, match_config: Any |None = None, first_player: int |None = None, validate_deck: bool = False) -> Game:
        """
        Start a match and return a live [`Game`].
        
        `player` / `opponent` / `extra_players` may be a list of card names
        (treated as the main deck) or a dict matching the engine `PlayerDeckList`
        (`main_deck`, `sideboard`, `commander`, ...).
        
        Unresolved card names always raise `ValueError`. Format deckbuilding
        rules are not enforced unless `validate_deck=Ture`.
        """

@final
class Game:
    """
    A started game: inspect legal actions, apply one, and read state.
    """
    def __repr__(self, /) -> str: ...
    def acting_seats(self, /) -> list[int]:
        """
        Seats currently authorized to submit an action.
        """
    def actions(self, /, seat: int |None = None, *, include_mana: bool = False) -> list[GameAction]:
        """
        Legal actions for the current decision.
        
        When `seat` is omitted, returns the engine's flat action list for the
        current prompt, with duplicate simultaneous-decision entries removed.
        Pass `seat` to get that viewer's legal actions, which is required when
        more than one seat may act. Mana abilities are omitted unless
        `include_mana=True`.
        """
    def apply(self, /, actor: int, action: GameAction, *, fast_forward: bool = False) -> tuple[Game, ActionResult]:
        """
        Apply `action` as `actor` (seat index).
        
        Clones this game, mutates the clone, and returns `(new_game, result)`.
        The receiver is left unchanged.
        
        `action` should be a [`GameAction`] from [`Game::actions`] (or
        [`GameAction::from_dict`]).
        """
    def apply_current(self, /, action: GameAction, *, fast_forward: bool = False) -> tuple[Game, ActionResult]:
        """
        Apply `action` as the single currently authorized seat.
        
        Raises `ValueError` when the game is over or more than one seat may act.
        Use [`Game::apply`] with an explicit seat for simultaneous decisions.
        """
    def battlefield(self, /) -> Any:
        """
        Trusted battlefield objects, including identities hidden from a seat.
        """
    def clone(self, /) -> Game:
        """
        Independent clone of this game. Prefer this over `state()` / `load_game`.
        """
    def compact_observation(self, /, seat: int) -> Any:
        """
        Compact seat-legal observation for bots.
        
        Built in Rust from the viewer-filtered state. Includes public zones,
        own hand names, mana, stack, combat, and the current prompt.
        """
    def exile(self, /) -> Any:
        """
        Objects in exile.
        """
    def graveyard(self, /, seat: int) -> Any:
        """
        Objects in `seat`'s graveyard.
        """
    def hand(self, /, seat: int) -> Any:
        """
        Trusted objects in `seat`'s hand, including an opponent's hidden cards.
        """
    def is_over(self, /) -> bool:
        """
        Whether the match has a winner or reached `GameOver`.
        """
    def object(self, /, object_id: int) -> Any:
        """
        Trusted lookup of one game object by numeric ID, including hidden zones.
        """
    def observation(self, /, seat: int) -> Any:
        """
        Seat-filtered observation for training and play.
        
        Hidden zones the seat cannot see are redacted. The trusted accessors
        (`state`, `player`, `hand`, `object`) still expose the full game.
        """
    @property
    def phase(self, /) -> str:
        """
        Current phase name.
        """
    def player(self, /, seat: int) -> Any:
        """
        Trusted player state for `seat`, including hidden hand and library order.
        
        This is an omniscient debug accessor. Training code should use
        [`Game::observation`].
        """
    def priority_player(self, /) -> int:
        """
        Seat that currently holds priority, if any.
        """
    def stack(self, /) -> Any:
        """
        Current stack entries.
        """
    def state(self, /) -> Any:
        """
        Full persisted `GameState` as a Python dict (same serde shape as WASM export).
        
        This snapshot is trusted and omniscient: it includes hidden zones and
        library order. Use [`Game::observation`] for a seat-legal view.
        Pass the result to [`Engine::load_game`] to resume from this snapshot.
        """
    @property
    def turn(self, /) -> int:
        """
        Current turn number.
        """
    def waiting_for(self, /) -> Any:
        """
        Current `waiting_for` prompt.
        """
    def winner(self, /) -> int |None:
        """
        Winning seat, or `None` if the game is unfinished or a draw.
        """

@final
class GameAction:
    """
    An engine `GameAction`. Returned by [`Game::actions`] and accepted by [`Game::apply`].
    """
    @property
    def __dict__(self, /) -> dict:
        """
        Flattened view of `kind` plus payload fields. Debuggers that inspect
        `__dict__` use this instead of the native `EngineAction` layout.
        """
    def __dir__(self, /) -> list[str]: ...
    def __eq__(self, other: object, /) -> bool: ...
    def __getattr__(self, name: str, /) -> Any: ...
    def __hash__(self, /) -> int: ...
    def __repr__(self, /) -> str: ...
    @property
    def data(self, /) -> Any:
        """
        Variant payload as a dict (or `None` for unit variants).
        
        Field names match the engine `GameAction` serde shape, so a `PlayLand`
        action exposes `{"object_id": ..., "card_id": ...}`. The same keys are
        also available as attributes (`action.object_id`) for debugger inspection.
        """
    @staticmethod
    def from_dict(value: Any) -> GameAction:
        """
        Build from the tagged JSON dict (`{"type": "...", "data": ...}`).
        """
    @property
    def kind(self, /) -> str:
        """
        Variant name, e.g. `"MulliganDecision"` or `"PassPriority"`.
        """
    def to_dict(self, /) -> Any:
        """
        Tagged dict matching the engine `GameAction` serde shape.
        """

def build_oracle_face(mtgjson: Any, oracle_id: str |None) -> Any:
    """
    Build a `CardFace` from MTGJSON atomic card data.
    
    `mtgjson` should be a dict matching the engine `AtomicCard` shape
    (`name`, `mana_cost`, `types`, `text`, `layout`, etc.).
    `oracle_id` is an optional Scryfall oracle ID.
    """

def build_oracle_face_multi(mtgjson: Any, oracle_id: str |None) -> Any:
    """
    Build a `CardFace` for a multi-face card, skipping MTGJSON keywords.
    
    See [`build_oracle_face`] for parameter details.
    """
