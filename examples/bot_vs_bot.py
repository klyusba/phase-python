#!/usr/bin/env python3
"""Play one Limited game with two phase-ai bots.

Loads ``card-data.json``, builds two 40-card mono-color decks (17 basics plus
23 spells on a Limited mana curve), then prints every bot decision and the
readable game log until a winner is decided.

Example:

    python examples/bot_vs_bot.py card-data.json
    python examples/bot_vs_bot.py card-data.json --colors Red Green --seed 7
"""

from __future__ import annotations

import argparse
import json
import random
import sys
from collections import Counter
from pathlib import Path
from typing import Any

from phase import Agent, Engine, Game, GameAction

COLORS = ("White", "Blue", "Black", "Red", "Green")
BASIC_LANDS = {
    "White": "Plains",
    "Blue": "Island",
    "Black": "Swamp",
    "Red": "Mountain",
    "Green": "Forest",
}
# 23 spells: typical Limited curve, with 6 meaning mana value 6 or more.
SPELL_CURVE = {1: 2, 2: 7, 3: 6, 4: 4, 5: 2, 6: 2}
DECK_SIZE = 40
LAND_COUNT = 17
SPELL_COUNT = DECK_SIZE - LAND_COUNT
MAX_COPIES = 3
SEAT_NAMES = {0: "Alice", 1: "Bob"}


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build two mono-color Limited decks and let two bots play.",
    )
    parser.add_argument(
        "card_data",
        nargs="?",
        default="card-data.json",
        help="Path to card-data.json (default: card-data.json)",
    )
    parser.add_argument(
        "--colors",
        nargs=2,
        metavar=("COLOR_A", "COLOR_B"),
        help="Mono colors for seat 0 and seat 1 (default: two random colors)",
    )
    parser.add_argument("--seed", type=int, default=42, help="RNG seed (default: 42)")
    parser.add_argument(
        "--difficulty",
        default="VeryHard",
        choices=("VeryEasy", "Easy", "Medium", "Hard", "VeryHard", "CEDH"),
        help="phase-ai difficulty for both bots (default: Easy)",
    )
    parser.add_argument(
        "--max-steps",
        type=int,
        default=2000,
        help="Stop if the game has not ended after this many decisions (default: 2000)",
    )
    parser.add_argument(
        "--verbose",
        action="store_true",
        help="Also print Detail log lines such as taps and mana production",
    )
    return parser.parse_args(argv)


def load_card_pool(path: Path) -> dict[str, dict[str, Any]]:
    with path.open(encoding="utf-8") as handle:
        data = json.load(handle)
    if not isinstance(data, dict):
        raise SystemExit(f"{path} is not a card-data.json object keyed by card name")
    return data


def mana_value(card: dict[str, Any]) -> int:
    cost = card.get("mana_cost") or {}
    if cost.get("type") != "Cost":
        return 0
    shards = cost.get("shards") or []
    # X is 0 in mana value; hybrid and Phyrexian shards still count as 1.
    return int(cost.get("generic") or 0) + sum(0 if shard == "X" else 1 for shard in shards)


def is_adventure_back(card: dict[str, Any]) -> bool:
    return card.get("layout") == "adventure" and card.get("face_index") == 1


def is_land(card: dict[str, Any]) -> bool:
    cores = (card.get("card_type") or {}).get("core_types") or []
    return "Land" in cores


def curve_bucket(value: int) -> int:
    if value <= 1:
        return 1
    if value >= 6:
        return 6
    return value


def playable_spells(
    cards: dict[str, dict[str, Any]],
    color: str,
    unsupported: set[str],
) -> list[dict[str, Any]]:
    pool: list[dict[str, Any]] = []
    seen: set[str] = set()
    for card in cards.values():
        name = card.get("name")
        if not name or name in seen:
            continue
        if name in unsupported or is_adventure_back(card) or is_land(card):
            continue
        if (card.get("color_identity") or []) != [color]:
            continue
        seen.add(name)
        pool.append(card)
    pool.sort(key=lambda card: (mana_value(card), card["name"]))
    return pool


def take_from_bucket(
    bucket: list[dict[str, Any]],
    copies: Counter[str],
    rng: random.Random,
) -> dict[str, Any] | None:
    eligible = [card for card in bucket if copies[card["name"]] < MAX_COPIES]
    if not eligible:
        return None
    unused = [card for card in eligible if copies[card["name"]] == 0]
    choice_pool = unused or eligible
    return rng.choice(choice_pool)


def nearest_buckets(target: int) -> list[int]:
    order = [target]
    for distance in range(1, 6):
        lower = target - distance
        upper = target + distance
        if lower >= 1:
            order.append(lower)
        if upper <= 6:
            order.append(upper)
    return order


def build_mono_deck(
    cards: dict[str, dict[str, Any]],
    color: str,
    unsupported: set[str],
    rng: random.Random,
) -> list[str]:
    if color not in BASIC_LANDS:
        raise SystemExit(f"Unknown color {color!r}. Choose one of: {', '.join(COLORS)}")

    land = BASIC_LANDS[color]
    if not any(card.get("name") == land for card in cards.values()):
        raise SystemExit(f"{land} is missing from the card data")

    pool = playable_spells(cards, color, unsupported)
    if not pool:
        raise SystemExit(f"No supported {color} spells found in the card data")

    buckets: dict[int, list[dict[str, Any]]] = {slot: [] for slot in range(1, 7)}
    for card in pool:
        buckets[curve_bucket(mana_value(card))].append(card)

    copies: Counter[str] = Counter()
    spells: list[str] = []
    for slot, wanted in SPELL_CURVE.items():
        for _ in range(wanted):
            picked = None
            for candidate_slot in nearest_buckets(slot):
                picked = take_from_bucket(buckets[candidate_slot], copies, rng)
                if picked is not None:
                    break
            if picked is None:
                raise SystemExit(
                    f"Could not fill a {SPELL_COUNT}-spell {color} deck "
                    f"from {len(pool)} cards with at most {MAX_COPIES} copies"
                )
            copies[picked["name"]] += 1
            spells.append(picked["name"])

    rng.shuffle(spells)
    return [land] * LAND_COUNT + spells


def print_deck(seat: int, color: str, deck: list[str], cards: dict[str, dict[str, Any]]) -> None:
    by_name = {card["name"]: card for card in cards.values()}
    counts = Counter(deck)
    print(f"{SEAT_NAMES[seat]} ({color}) — {len(deck)} cards")
    print(f"  {counts[BASIC_LANDS[color]]} {BASIC_LANDS[color]}")
    curve: Counter[int] = Counter()
    for name, count in sorted(counts.items()):
        if name == BASIC_LANDS[color]:
            continue
        card = by_name[name]
        value = mana_value(card)
        curve[curve_bucket(value)] += count
        copies = f" x{count}" if count > 1 else ""
        print(f"  {value}  {name}{copies}")
    print(
        "  curve: "
        + "  ".join(f"{slot if slot < 6 else '6+'}:{curve[slot]}" for slot in range(1, 7))
    )
    print()


def object_name(game: Game, object_id: Any) -> str:
    try:
        obj = game.object(int(object_id))
    except (TypeError, ValueError):
        return str(object_id)
    if isinstance(obj, dict) and obj.get("name"):
        return str(obj["name"])
    return str(object_id)


def describe_target(game: Game, target: Any) -> str:
    if target is None:
        return "none"
    if isinstance(target, dict):
        if "Player" in target:
            seat = int(target["Player"])
            return SEAT_NAMES.get(seat, f"Player {seat + 1}")
        if "Object" in target:
            return object_name(game, target["Object"])
        if target.get("type") == "Player":
            seat = int(target.get("data"))
            return SEAT_NAMES.get(seat, f"Player {seat + 1}")
        if target.get("type") == "Object":
            return object_name(game, target.get("data"))
    if isinstance(target, int):
        return object_name(game, target)
    return str(target)


def describe_action(game: Game, action: GameAction) -> str:
    payload = action.to_dict()
    data = payload.get("data")
    kind = action.kind
    if not isinstance(data, dict):
        return kind

    if kind == "MulliganDecision":
        choice = (data.get("choice") or {}).get("type") or data.get("choice")
        return f"MulliganDecision {choice}"
    if kind in {"PlayLand", "CastSpell"} and "object_id" in data:
        name = object_name(game, data["object_id"])
        targets = data.get("targets") or []
        if targets:
            named = ", ".join(describe_target(game, target) for target in targets)
            return f"{kind} {name} targeting {named}"
        return f"{kind} {name}"
    if kind == "DeclareAttackers":
        attacks = data.get("attacks") or data.get("attackers") or []
        if not attacks:
            return "DeclareAttackers (none)"
        parts = []
        for item in attacks:
            if isinstance(item, (list, tuple)) and len(item) == 2:
                attacker, target = item
                parts.append(f"{object_name(game, attacker)} -> {describe_target(game, target)}")
            elif isinstance(item, dict) and "object_id" in item:
                parts.append(object_name(game, item["object_id"]))
            else:
                parts.append(str(item))
        return "DeclareAttackers " + ", ".join(parts)
    if kind == "DeclareBlockers":
        assignments = data.get("assignments") or []
        if not assignments:
            return "DeclareBlockers (none)"
        parts = []
        for item in assignments:
            if isinstance(item, (list, tuple)) and len(item) == 2:
                blocker, attacker = item
                parts.append(f"{object_name(game, blocker)} blocks {object_name(game, attacker)}")
            else:
                parts.append(str(item))
        return "DeclareBlockers " + "; ".join(parts)
    if kind == "ChooseTarget" and "target" in data:
        return f"ChooseTarget {describe_target(game, data['target'])}"
    if kind == "SelectCards":
        cards = data.get("cards") or []
        names = ", ".join(object_name(game, card_id) for card_id in cards) or "(none)"
        return f"SelectCards {names}"
    if kind == "ChooseAdventureFace":
        face = "creature" if data.get("creature") else "adventure"
        return f"ChooseAdventureFace {face}"
    if kind == "AssignCombatDamage":
        assignments = data.get("assignments") or []
        parts = [
            f"{object_name(game, object_id)} takes {amount}"
            for object_id, amount in assignments
            if isinstance(object_id, int)
        ]
        return "AssignCombatDamage " + (", ".join(parts) if parts else json.dumps(data, default=str))
    if "object_id" in data:
        return f"{kind} {object_name(game, data['object_id'])}"
    compact = json.dumps(data, ensure_ascii=False, default=str)
    if len(compact) > 160:
        compact = compact[:157] + "..."
    return f"{kind} {compact}"


def render_segment(segment: dict[str, Any]) -> str:
    value = segment.get("value")
    kind = segment.get("type")
    if kind == "Text":
        return str(value)
    if isinstance(value, dict):
        if "name" in value:
            return str(value["name"])
        if "total" in value:
            return str(value["total"])
        return json.dumps(value, ensure_ascii=False, default=str)
    if value is None:
        return ""
    return str(value)


def render_log_entry(entry: dict[str, Any]) -> str:
    return "".join(render_segment(segment) for segment in entry.get("segments") or [])


def should_print_log(entry: dict[str, Any], *, verbose: bool) -> bool:
    text = render_log_entry(entry)
    if text.startswith("Priority passes"):
        return False
    importance = (entry.get("presentation") or {}).get("importance")
    if verbose:
        return True
    return importance in {"Essential", "Context"}


def print_events(result: Any, *, verbose: bool) -> None:
    for entry in result.log_entries or []:
        if should_print_log(entry, verbose=verbose):
            print(f"    {render_log_entry(entry)}")
    if not verbose:
        return
    for event in result.events or []:
        event_type = event.get("type")
        data = event.get("data") if isinstance(event.get("data"), dict) else {}
        summary = {
            key: data[key]
            for key in data
            if key not in {"record", "lki", "trigger_definitions", "trigger_source_context"}
        }
        print(f"    event {event_type} {json.dumps(summary, ensure_ascii=False, default=str)}")


def choose_colors(requested: list[str] | None, rng: random.Random) -> tuple[str, str]:
    if requested:
        colors = []
        for raw in requested:
            color = raw.capitalize()
            if color not in COLORS:
                raise SystemExit(f"Unknown color {raw!r}. Choose one of: {', '.join(COLORS)}")
            colors.append(color)
        return colors[0], colors[1]
    first, second = rng.sample(COLORS, 2)
    return first, second


def play_game(
    engine: Engine,
    deck_a: list[str],
    deck_b: list[str],
    *,
    seed: int,
    difficulty: str,
    max_steps: int,
    verbose: bool,
) -> None:
    game = engine.new_game(
        deck_a,
        deck_b,
        seed=seed,
        format="Limited",
        first_player=0,
        validate_deck=False,
    )
    bots = [Agent(difficulty), Agent(difficulty)]
    print(f"Game start — {difficulty} vs {difficulty}, seed {seed}, Limited")
    print()

    steps = 0
    last_turn_phase: tuple[Any, Any] | None = None
    while not game.is_over():
        if steps >= max_steps:
            raise SystemExit(f"Stopped after {max_steps} decisions without a winner")
        seats = list(game.acting_seats())
        if not seats:
            raise SystemExit(f"No acting seat while waiting for {game.waiting_for()}")

        seat = seats[0]
        action = bots[seat].choose_action(game, seat, seed=seed + steps)
        if action is None:
            legal = list(game.actions(seat))
            if not legal:
                raise SystemExit(f"{SEAT_NAMES[seat]} had no legal action")
            action = legal[0]
            print(f"{SEAT_NAMES[seat]} fallback {describe_action(game, action)}")
        else:
            marker = (game.turn, game.phase)
            if marker != last_turn_phase:
                print(f"-- turn {game.turn} {game.phase} --")
                last_turn_phase = marker
            print(f"{SEAT_NAMES[seat]} decides {describe_action(game, action)}")

        game, result = game.apply(seat, action, fast_forward=True)
        print_events(result, verbose=verbose)
        steps += 1

    winner = game.winner()
    print()
    if winner is None:
        print(f"Game over after {steps} decisions on turn {game.turn}: draw")
    else:
        print(
            f"Game over after {steps} decisions on turn {game.turn}: "
            f"{SEAT_NAMES.get(winner, winner)} wins"
        )
    for seat in (0, 1):
        obs = game.compact_observation(seat)
        player = next(entry for entry in obs["players"] if entry["seat"] == seat)
        print(
            f"  {SEAT_NAMES[seat]}: {player['life']} life, "
            f"{player['library_count']} cards in library"
        )


def main(argv: list[str] | None = None) -> None:
    args = parse_args(argv)
    path = Path(args.card_data)
    if not path.is_file():
        raise SystemExit(f"Card data not found: {path}")

    rng = random.Random(args.seed)
    cards = load_card_pool(path)
    engine = Engine.from_path(str(path))
    unsupported = {
        row["card_name"]
        for row in engine.get_card_coverage()
        if not row.get("supported")
    }
    color_a, color_b = choose_colors(args.colors, rng)
    deck_a = build_mono_deck(cards, color_a, unsupported, rng)
    deck_b = build_mono_deck(cards, color_b, unsupported, rng)

    print(f"Loaded {engine.card_count()} faces from {path}")
    if unsupported:
        print(f"Skipping {len(unsupported)} unsupported cards")
    print()
    print_deck(0, color_a, deck_a, cards)
    print_deck(1, color_b, deck_b, cards)
    play_game(
        engine,
        deck_a,
        deck_b,
        seed=args.seed,
        difficulty=args.difficulty,
        max_steps=args.max_steps,
        verbose=args.verbose,
    )


if __name__ == "__main__":
    try:
        main()
    except BrokenPipeError:
        sys.exit(0)
