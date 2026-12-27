# simplified version of crates/engine/src/bin/oracle_gen.rs
import argparse
import gzip
import json
import os
import time
import urllib.error
import urllib.parse
import urllib.request
from collections import defaultdict

from phase import build_oracle_face, build_oracle_face_multi

INPUT_PATH = "AtomicCards.json.gz"
OUTPUT_PATH = "card-data.json"
SOURCE_URL = "https://mtgjson.com/api/v5/AtomicCards.json.gz"
SCRYFALL_USER_AGENT = "phase-gen/0.1 (https://github.com/phase-rs/phase)"
SCRYFALL_SEARCH_URL = "https://api.scryfall.com/cards/search"
# Scryfall search is limited to ~2 requests/second.
SCRYFALL_REQUEST_GAP_S = 0.55

MULTI_LAYOUTS = {
    "split",
    "flip",
    "transform",
    "meld",
    "adventure",
    "modal_dfc",
    "prepare",
    "aftermath",
}

SUPERTYPES = frozenset(
    {"Basic", "Legendary", "Snow",}
)

def legality_score(card: dict) -> int:
    return sum(1 for status in (card.get("legalities") or {}).values() if status.lower() == "legal")


def make_entry(face: dict, layout=None, face_index=None) -> dict:
    entry = dict(face)
    if layout:
        entry["layout"] = layout
    if face_index is not None:
        entry["face_index"] = face_index
    return entry


def attach_legalities(entry: dict, source: dict) -> dict:
    legalities = source.get("legalities")
    if legalities and not entry.get("legalities"):
        entry["legalities"] = dict(legalities)
    return entry


def attach_export_fields(entry: dict, source: dict) -> dict:
    legalities = source.get("legalities")
    if legalities and not entry.get("legalities"):
        entry["legalities"] = dict(legalities)
    rarity = source.get("rarity")
    if rarity and not entry.get("rarity"):
        entry["rarity"] = str(rarity).lower()
    return entry


def insert_face(result: dict, entry: dict) -> None:
    key = entry['name'].lower()
    existing = result.get(key)
    if existing is None:
        result[key] = entry
        return
    # Standalone paper cards win over a multi-face back face of the same name.
    if existing.get("layout") and not entry.get("layout"):
        result[key] = entry


def oracle_id(card: dict) -> str | None:
    return (card.get("identifiers") or {}).get("scryfallOracleId")


def load_json(path: str):
    if path.endswith(".gz"):
        with gzip.open(path, "rt", encoding="utf-8") as f:
            return json.load(f)
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def dedupe_set_faces(cards: list) -> list:
    unique = []
    seen = set()
    for card in cards:
        key = (card.get("faceName") or card.get("name"), card.get("side"), oracle_id(card))
        if key in seen:
            continue
        seen.add(key)
        unique.append(card)
    unique.sort(key=lambda c: c.get("side") or "a")
    return unique


def groups_from_set_cards(cards: list):
    by_name = defaultdict(list)
    for card in cards:
        if isinstance(card, dict) and card.get("name"):
            by_name[card["name"]].append(card)
    for name, group in by_name.items():
        yield name, dedupe_set_faces(group)


def load_card_groups(file_path: str):
    root = load_json(file_path)
    data = root.get("data", {})
    if "cards" in data:
        yield from groups_from_set_cards(data["cards"])
    else:
        for name, cards in data.items():
            if isinstance(cards, list):
                yield name, cards


def process_group(cards: list, result: dict) -> None:
    faces = [c for c in cards if isinstance(c, dict) and not c.get("isFunny")]
    if not faces or len(faces) > 2:
        return

    if len(faces) == 1:
        source = faces[0]
        face = attach_export_fields(build_oracle_face(source, oracle_id(source)), source)
        insert_face(result, face)
        return

    if len(faces) == 2 and faces[1]['subtypes'] == ['Omen']:
        # fix Omen -> adventure layout. in mtgjson data they have layout 'reversible_card'
        layouts = {'adventure', }
    else:
        layouts = {f.get("layout", "normal") for f in faces}
    if layouts <= MULTI_LAYOUTS:
        oid = oracle_id(faces[0])
        layout_str = 'adventure' if layouts == {'adventure', } else faces[0].get("layout")
        face_a = build_oracle_face_multi(faces[0], oid)
        face_b = build_oracle_face_multi(faces[1], oid)

        for idx, face in enumerate([face_a, face_b]):
            insert_face(
                result,
                attach_export_fields(
                    make_entry(
                        face,
                        layout=layout_str,
                        face_index=idx,
                    ),
                    faces[idx],
                ),
            )
        return

    if all(f.get("layout", "normal") not in MULTI_LAYOUTS for f in faces):
        # name collisions
        source = max(faces, key=legality_score)
        face = attach_export_fields(build_oracle_face(source, oracle_id(source)), source)
        insert_face(result, face)


def parse_type_line(type_line: str | None) -> tuple[list[str], list[str], list[str]]:
    if not type_line:
        return [], [], []
    normalized = type_line.replace("–", "—")
    if "—" in normalized:
        left, right = normalized.split("—", 1)
    else:
        left, right = normalized, ""
    types: list[str] = []
    supertypes: list[str] = []
    for word in left.split():
        if word in SUPERTYPES:
            supertypes.append(word)
        else:
            types.append(word)
    subtypes = right.split() if right.strip() else []
    return types, subtypes, supertypes


def _optional_str(value) -> str | None:
    if value is None:
        return None
    text = str(value)
    return text if text else None


def scryfall_face_to_atomic(
    card: dict,
    face: dict,
    *,
    side: str | None,
    face_name: str | None,
) -> dict:
    type_line = face.get("type_line") or card.get("type_line")
    types, subtypes, supertypes = parse_type_line(type_line)
    colors = face.get("colors")
    if colors is None:
        colors = card.get("colors") or []
    mana_cost = _optional_str(face.get("mana_cost"))
    if mana_cost is None and side is None:
        mana_cost = _optional_str(card.get("mana_cost"))
    keywords = card.get("keywords") or None
    is_funny = card.get("set_type") == "funny" or card.get("border_color") == "silver"

    return {
        "name": card.get("name"),
        "faceName": face_name,
        "side": side,
        "manaCost": mana_cost,
        "manaValue": float(card.get("cmc") or 0.0),
        "colors": list(colors),
        "colorIdentity": list(card.get("color_identity") or []),
        "power": _optional_str(face.get("power", card.get("power") if side is None else None)),
        "toughness": _optional_str(
            face.get("toughness", card.get("toughness") if side is None else None)
        ),
        "loyalty": _optional_str(face.get("loyalty", card.get("loyalty") if side is None else None)),
        "defense": _optional_str(face.get("defense", card.get("defense") if side is None else None)),
        "text": _optional_str(face.get("oracle_text", card.get("oracle_text") if side is None else None)),
        "layout": card.get("layout") or "normal",
        "type": type_line,
        "types": types,
        "subtypes": subtypes,
        "supertypes": supertypes,
        "keywords": list(keywords) if keywords else None,
        "legalities": dict(card.get("legalities") or {}),
        "rarity": _optional_str(card.get("rarity")),
        "isFunny": is_funny,
        "identifiers": {
            "scryfallId": card.get("id"),
            "scryfallOracleId": card.get("oracle_id"),
        },
    }


def scryfall_card_to_atomic_faces(card: dict) -> list[dict]:
    faces = card.get("card_faces") or []
    if len(faces) >= 2:
        sides = "abcdefghijklmnopqrstuvwxyz"
        return [
            scryfall_face_to_atomic(
                card,
                face,
                side=sides[idx] if idx < len(sides) else str(idx),
                face_name=face.get("name"),
            )
            for idx, face in enumerate(faces)
        ]
    return [scryfall_face_to_atomic(card, card, side=None, face_name=None)]


def scryfall_get_json(url: str) -> dict:
    req = urllib.request.Request(
        url,
        headers={
            "User-Agent": SCRYFALL_USER_AGENT,
            "Accept": "application/json",
        },
    )
    with urllib.request.urlopen(req) as resp:
        return json.load(resp)


def fetch_scryfall_set_cards(set_name: str) -> list[dict]:
    query = urllib.parse.urlencode(
        {
            "q": f"e:{set_name.lower()}",
            "order": "set",
        }
    )
    url: str | None = f"{SCRYFALL_SEARCH_URL}?{query}"
    cards: list[dict] = []
    while url:
        try:
            page = scryfall_get_json(url)
        except urllib.error.HTTPError as exc:
            if exc.code == 404:
                raise SystemExit(f"Scryfall found no cards for set {set_name}") from exc
            raise
        cards.extend(page.get("data") or [])
        url = page.get("next_page")
        if url:
            time.sleep(SCRYFALL_REQUEST_GAP_S)
    return cards


def resolve_scryfall_set_input(set_name: str) -> str:
    for candidate in (f"{set_name}.scryfall.json", f"{set_name}.scryfall.json.gz"):
        if os.path.exists(candidate):
            return candidate
    return f"{set_name}.scryfall.json"


def ensure_scryfall_set(file_path: str, set_name: str) -> None:
    if os.path.exists(file_path):
        return
    print(f"Downloading set {set_name} from Scryfall -> {file_path}")
    raw_cards = fetch_scryfall_set_cards(set_name)
    atomic_faces: list[dict] = []
    for card in raw_cards:
        atomic_faces.extend(scryfall_card_to_atomic_faces(card))
    payload = {"data": {"cards": atomic_faces, "source": "scryfall", "setCode": set_name}}
    tmp_path = file_path + ".tmp"
    try:
        with open(tmp_path, "w", encoding="utf-8") as f:
            json.dump(payload, f, ensure_ascii=False, separators=(",", ":"))
        os.replace(tmp_path, file_path)
    except Exception:
        if os.path.exists(tmp_path):
            os.remove(tmp_path)
        raise


def ensure_source(file_path: str, source_url: str) -> None:
    if os.path.exists(file_path):
        return
    print(f"Downloading {source_url} -> {file_path}")
    tmp_path = file_path + ".tmp"
    try:
        urllib.request.urlretrieve(source_url, tmp_path)
        os.replace(tmp_path, file_path)
    except Exception:
        if os.path.exists(tmp_path):
            os.remove(tmp_path)
        raise


def process_cards(file_path: str, output_path: str) -> None:
    print(f"Processing cards from: {file_path}")
    result = {}
    for name, cards in load_card_groups(file_path):
        try:
            process_group(cards, result)
        except Exception as exc:
            print(f"Skipping {name}: {exc}")
            continue

    with open(output_path, "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False, separators=(",", ":"), sort_keys=True)
    print(f"Wrote {len(result)} faces to {output_path}")


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(
        prog="phase-gen",
        description="Generate card-data.json from MTGJSON AtomicCards or a single Scryfall set.",
    )
    parser.add_argument(
        "-i",
        "--input",
        default=None,
        help="Path to AtomicCards.json.gz or a set JSON (downloaded if missing)",
    )
    parser.add_argument(
        "-o",
        "--output",
        default=OUTPUT_PATH,
        help="Path to write card-data.json",
    )
    parser.add_argument(
        "--set",
        dest="set_name",
        help="Set code (e.g. HOB). Downloads that set from Scryfall and reads cards from data.cards",
    )
    args = parser.parse_args(argv)
    if args.set_name:
        set_name = args.set_name.upper()
        input_path = args.input if args.input is not None else resolve_scryfall_set_input(set_name)
        ensure_scryfall_set(input_path, set_name)
    else:
        input_path = args.input if args.input is not None else INPUT_PATH
        ensure_source(input_path, SOURCE_URL)

    process_cards(input_path, args.output)


if __name__ == "__main__":
    main()
