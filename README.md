# phase-python

Unofficial Python bindings for the [phase.rs](https://github.com/phase-rs/phase) Magic: The Gathering rules engine.

```python
from phase import Engine, Game, GameAction, Env
```

Install from PyPI (prebuilt wheels; no Rust toolchain required):

```bash
pip install phase-python
```

The import name is `phase`. The distribution is `phase-python` because `phase` is already taken on PyPI.

## Card data

The engine needs a `card-data.json` oracle export. After installing the package, generate one with:

```bash
phase-gen -o card-data.json
```

Or generate `card-data.json` for one set only:
```bash
phase-gen --set SET -o card-data.json
```

If `AtomicCards.json.gz` is missing, `phase-gen` downloads it from [MTGJSON](https://mtgjson.com). You can also pass an existing dump:

```bash
phase-gen -i AtomicCards.json.gz -o card-data.json
```

You can generate a `card-data.json` for a single set with

```bash
phase-gen -i HOB.json -o card-data.json
```

Regenerate card data after upgrading this package so format legalities are present. `new_game` rejects unresolved names and, by default, decks that are illegal for the chosen format.

A hosted snapshot is available at https://data.phase-rs.dev/card-data.json.

## Check coverage

```bash
phase-coverage card-data.json
```

Train and evaluate bots on a coverage-checked pool. Unsupported cards can enter a library and then fail to play as printed.

## Quick start

```python
from phase import Engine

engine = Engine.from_path("card-data.json")
game = engine.new_game(
    player=["Forest"] * 60,
    opponent=["Forest"] * 60,
    seed=42,
    first_player=0,
)

seat = game.acting_seats()[0]
actions = game.actions(seat)
game, result = game.apply(seat, actions[0])
```

For bot loops, use `phase.Env` and `game.compact_observation(seat)`. See [API.md](API.md) and [BOTS.md](BOTS.md).

## Develop from source

Requires Rust (see `rust-toolchain.toml`) and Python 3.11+.

```bash
uv venv && source .venv/bin/activate
uv pip install maturin
maturin develop --generate-stubs
python -m unittest tests.test_bindings
```

## License

MIT
