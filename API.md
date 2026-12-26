# phase Python API

PyO3 bindings for the [phase.rs](https://github.com/phase-rs/phase) Magic: The Gathering rules engine (`phase-engine`).

```python
from phase import Engine, Game, GameAction, Agent, Env
```

## Install

From PyPI (the distribution name is `phase-python`; the import remains `phase`):

```bash
pip install phase-python
phase-gen -o card-data.json
```

From a source checkout, requires Rust (the same nightly pin as phase: see `rust-toolchain.toml`) and Python 3.11+.

```bash
uv venv && source .venv/bin/activate
uv pip install maturin
maturin develop -F experimental-inspect --generate-stubs
```

`phase-gen` writes `card-data.json` from [MTGJSON AtomicCards](https://mtgjson.com). If the gzip dump is missing, it is downloaded automatically. A hosted snapshot is also available at https://data.phase-rs.dev/card-data.json.

## Quick start

```python
from phase import Engine

engine = Engine.from_path("tests/fixtures/forest.json")
game = engine.new_game(
    player=["Forest"] * 60,
    opponent=["Forest"] * 60,
    seed=42,
    first_player=0,
)

seat = game.acting_seats()[0]
actions = game.actions(seat)
game, result = game.apply(seat, actions[0])

saved = game.state()
resumed = engine.load_game(saved)
```

## `Engine`

Loaded card database. Create games from decks or from a saved snapshot.

### `Engine.from_path(path) -> Engine`

Load a `card-data.json` export from disk.

### `Engine.from_json(json: str) -> Engine`

Load the same export from a JSON string.

### `Engine.card_count() -> int`

Number of card faces in the loaded database.

### `Engine.get_card_coverage() -> list[dict]`

Per-card coverage results from the engine analyzer.

### `Engine.new_game(player, opponent, *, extra_players=None, seed=42, format="Standard", format_config=None, match_config=None, first_player=None, validate_deck=False) -> Game`

Start a match: resolve decks against the card database, hydrate libraries, then run `start_game` (or `start_game_with_starting_player` if `first_player` is set).

**Decks** (`player`, `opponent`, and each entry in `extra_players`) may be:

- a `list[str]` of card names (treated as `main_deck`)
- a dict matching the engine `PlayerDeckList`:

| Field | Default |
| --- | --- |
| `main_deck` | required if using a dict |
| `sideboard` | `[]` |
| `commander` | `[]` |
| `companion` | `[]` |
| `attraction_deck` | `[]` |
| `planar_deck` | `[]` |
| `scheme_deck` | `[]` |
| `contraption_deck` | `[]` |
| `sticker_sheets` | `[]` |
| `signature_spell` | `[]` |
| `bracket_tier` | engine default (`Core`) |

Seat 0 is `player`, seat 1 is `opponent`, further seats are `extra_players` (player count is `2 + len(extra_players)`). Unresolved card names raise `ValueError`. Format deckbuilding rules are not enforced unless `validate_deck=True`.

**Keyword arguments**

| Name | Meaning |
| --- | --- |
| `seed` | RNG seed (`u64`, default `42`) |
| `format` | Engine `GameFormat` name, e.g. `"Standard"`, `"Modern"`, `"Commander"` |
| `format_config` | Optional dict matching engine `FormatConfig` (overrides `format`) |
| `match_config` | Optional dict matching engine `MatchConfig` |
| `first_player` | Optional seat index. If set, skip the CR 103.1 die roll and start that player |
| `validate_deck` | Enforce format deckbuilding rules (default `False`) |

`format` strings are the serde names of `GameFormat`: `Standard`, `Limited`, `Commander`, `Pioneer`, `Modern`, `Premodern`, `Legacy`, `Vintage`, `Historic`, `Timeless`, `Pauper`, `PauperCommander`, `DuelCommander`, `TinyLeaders`, `Oathbreaker`, `Brawl`, `HistoricBrawl`, `FreeForAll`, `TwoHeadedGiant`, `Archenemy`, `Planechase`, `Momir`.

`card-data.json` must include `legalities` for format validation. Current `phase-gen` writes them.

### `Engine.load_game(state) -> Game`

Resume from a previously exported snapshot. `state` may be:

- the dict returned by `Game.state()`
- a JSON string of that dict
- a WASM trusted envelope (`{"state": ...}`)

Restore deserializes through `PersistedGameState`, rehydrates printed cards from this engine’s database, rebuilds combat declaration display, fast-forwards the RNG to the captured offset, and recovers an orphaned Resolve All latch if present.

Use the same (or compatible) card database that produced the snapshot.

## `Game`

A live match. The engine `GameState` is held in Rust; only snapshots and prompts are converted to Python dicts.

### Decision boundary

- `game.acting_seats() -> list[int]` — seats that may submit now
- `game.is_over() -> bool`
- `game.winner() -> int | None`
- `game.clone() -> Game` — independent copy; prefer this over save/restore
- `game.observation(seat) -> dict` — viewer-filtered state for that seat
- `game.compact_observation(seat) -> dict` — compact seat-legal view for bots

`observation` and `compact_observation` are the training views. `state()`, `player()`, `hand()`, and `object()` remain trusted omniscient accessors.

Python values are converted directly from the engine types. Card-data files and `load_game` JSON strings still use JSON. Integer map keys such as object IDs stay integers in these dicts; `load_game` accepts both integer and string keys.

### `Game.actions(seat=None, *, include_mana=False) -> list[GameAction]`

Legal actions for the current decision. Duplicate simultaneous-decision entries are removed. Pass `seat` when more than one seat may act. Mana abilities are omitted unless `include_mana=True`.

### `Game.apply(actor: int, action, *, fast_forward=False) -> tuple[Game, ActionResult]`

Apply `action` as seat `actor` (trusted seat index, `0` / `1` / …).

`action` should be a `GameAction` from `actions()` (or `GameAction.from_dict`).

Clones this game, mutates the clone, and returns `(new_game, result)`. The
receiver is left unchanged.

### `Game.apply_current(action, *, fast_forward=False) -> tuple[Game, ActionResult]`

Apply `action` as the single currently authorized seat. Raises `ValueError` if the game is over or more than one seat may act.

`ActionResult` is native and frozen. Its `events`, `waiting_for`, and
`log_entries` properties are converted to Python values on access. `to_dict()`
returns the legacy dict shape.

| Key | Meaning |
| --- | --- |
| `events` | list of `GameEvent` dicts |
| `waiting_for` | current prompt after the action |
| `log_entries` | omitted when empty |
| `fast_forwarded` | number of automatic pass-priority actions |

When `fast_forward=True`, the engine continues while `PassPriority` is the
only legal action, stopping as soon as the player has a meaningful choice.

Raises `ValueError` if the action is illegal for that actor.

### `Game.state() -> dict`

Full trusted persistence snapshot (same serde shape as the WASM export, including RNG high-water and hidden zones). Pass to `Engine.load_game`. This clones and serializes the whole `GameState`; it is the expensive path.

### `Game.compact_observation(seat) -> dict`

Seat-legal compact view built in Rust from the viewer-filtered state:

- acting seats, winner, turn, phase, priority, active player
- full `waiting_for` prompt
- per-player life, poison, energy, zone counts, mana, own hand names, graveyard names
- battlefield permanents with controller, tapped, P/T, damage, summoning sickness, counters
- stack entries, exile names, and combat attackers/blockers

Opponent hand names and library order stay hidden.

### `Game.waiting_for() -> dict`

Current `WaitingFor` prompt as a Python dict.

### `Game.priority_player() -> int`

Seat that currently holds priority. This is not a substitute for `acting_seats()`.

### Trusted state inspection

- `game.turn` and `game.phase`
- `game.player(seat)`
- `game.battlefield()`
- `game.hand(seat)`
- `game.graveyard(seat)`
- `game.exile()`
- `game.stack()`
- `game.object(object_id)`

These methods can reveal hidden information. Zone methods return full game objects as Python dicts rather than only object IDs.

## `Agent`

Built-in phase-ai baseline.

```python
from phase import Agent

agent = Agent("Medium")
action = agent.choose_action(game, seat)
```

- `Agent(difficulty="Medium")` — `VeryEasy`, `Easy`, `Medium`, `Hard`, `VeryHard`, `CEDH`
- `choose_action(game, actor, *, seed=None)`
- `choose_attackers(game, actor) -> list[int]`
- `choose_blockers(game, actor) -> list[tuple[int, int]]`
- `evaluate_state(game, seat) -> float`

Search uses the Native platform preset scaled for the current player count.

## `Env`

Tiny self-play helper. `reset()` returns `(observation, legal_actions, acting_seats)`. `step(action_or_index, seat=None)` returns `(observation, legal_actions, acting_seats, reward, done)`. Reward is `+1` / `-1` / `0` from seat 0's perspective when the game ends.

See [BOTS.md](BOTS.md).

## `GameAction`

Frozen wrapper around the engine `GameAction` enum. Listing and applying actions copies the Rust value; it does not round-trip JSON.

```python
action = game.actions(0)[0]
action.kind          # e.g. "MulliganDecision", "PassPriority"
game, result = game.apply(0, action)
```

| Member | Meaning |
| --- | --- |
| `kind` | Variant name |
| `to_dict()` | Tagged dict (`{"type": "...", "data": ...}`) |
| `GameAction.from_dict(d)` | Build from that tagged dict |
| `==` / `hash()` | Compares or hashes the underlying engine action |

`repr` is `GameAction(<kind>)`.


## Errors

Engine and decode failures surface as `ValueError` with a message (invalid action, unknown format, unresolved card name, deck validation, empty library, restore failure, and so on).

## Notes

- `actor` in `apply` is the seat submitting the action, not a value taken from the action payload.
- Mana abilities are omitted from the default `actions()` list (same as the engine `legal_actions` helper). `CastSpell` auto-pays unless a policy requests `include_mana=True`.
- `Game.state()` / `load_game` are for save/restore. The hot loop is `acting_seats()` → `actions(seat)` → `apply`.
- Train from `observation(seat)`, not from the trusted snapshot.
