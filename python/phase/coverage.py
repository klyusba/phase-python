"""Print a card coverage report from ``Engine.get_card_coverage``."""

from __future__ import annotations

import argparse
from collections import Counter
from typing import Any

from phase import Engine

DEFAULT_PATH = "card-data.json"
TOP_GAPS_LEN = 50


def top_gaps(cards: list[dict[str, Any]], limit: int = TOP_GAPS_LEN) -> list[dict[str, Any]]:
    """Rank gap handlers by frequency (same ordering as the engine report)."""
    freq: Counter[str] = Counter()
    single: Counter[str] = Counter()

    for card in cards:
        gaps = card.get("gap_details") or []
        for gap in gaps:
            freq[gap["handler"]] += 1
        if len(gaps) == 1:
            single[gaps[0]["handler"]] += 1

    ranked = sorted(freq.items(), key=lambda item: (-item[1], item[0]))[:limit]
    return [
        {
            "handler": handler,
            "total_count": total_count,
            "single_gap_cards": single.get(handler, 0),
        }
        for handler, total_count in ranked
    ]


def unsupported_cards(cards: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Unsupported cards with their gap handlers (and optional source text)."""
    rows: list[dict[str, Any]] = []
    for card in cards:
        if card.get("supported"):
            continue
        gaps = []
        for gap in card.get("gap_details") or []:
            entry: dict[str, Any] = {"handler": gap["handler"]}
            source = gap.get("source_text")
            if source:
                entry["source_text"] = source
            gaps.append(entry)
        rows.append(
            {
                "card_name": card["card_name"],
                "gap_count": card.get("gap_count", len(gaps)),
                "gaps": gaps,
            }
        )
    rows.sort(key=lambda row: (row["gap_count"], row["card_name"].lower()))
    return rows


def print_report(cards: list[dict[str, Any]], *, top_n: int = TOP_GAPS_LEN) -> None:
    total_cards = len(cards)
    supported = sum(1 for card in cards if card.get("supported"))
    pct = (supported / total_cards * 100.0) if total_cards else 0.0
    gaps = top_gaps(cards, limit=top_n)
    unsupported = unsupported_cards(cards)

    print(f"total_cards: {total_cards}")
    print(f"supported_cards: {supported} ({pct:.1f}%)")
    print()
    print(f"top_gaps ({len(gaps)}):")
    if not gaps:
        print("  (none)")
    else:
        for gap in gaps:
            print(
                f"  {gap['handler']} — {gap['total_count']} total, "
                f"{gap['single_gap_cards']} single-gap"
            )

    print()
    print(f"unsupported_cards ({len(unsupported)}):")
    if not unsupported:
        print("  (none)")
        return

    for card in unsupported:
        handlers = ", ".join(gap["handler"] for gap in card["gaps"]) or "(no gap details)"
        print(f"  {card['card_name']} [{card['gap_count']}] — {handlers}")
        for gap in card["gaps"]:
            source = gap.get("source_text")
            if source:
                print(f"    {gap['handler']}: {source}")


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(
        description="Print card coverage from Engine.get_card_coverage()",
    )
    parser.add_argument(
        "path",
        nargs="?",
        default=DEFAULT_PATH,
        help=f"Path to card-data.json (default: {DEFAULT_PATH})",
    )
    parser.add_argument(
        "--top",
        type=int,
        default=TOP_GAPS_LEN,
        help=f"Number of top gaps to print (default: {TOP_GAPS_LEN})",
    )
    args = parser.parse_args(argv)

    engine = Engine.from_path(args.path)
    cards = engine.get_card_coverage()
    print_report(cards, top_n=args.top)


if __name__ == "__main__":
    main()
