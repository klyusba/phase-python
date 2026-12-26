"""Tiny two-player environment for prototyping Magic bots.

The environment never trains on the trusted engine snapshot. Each step returns
the acting seat's compact observation and that seat's legal actions.
"""

from __future__ import annotations

from typing import Any

from phase._phase import Engine, Game, GameAction


def _card_name(obj: Any) -> str | None:
    if isinstance(obj, dict):
        name = obj.get("name")
        return str(name) if name else None
    return None


def _zone_objects(state: dict[str, Any], ids: Any) -> list[dict[str, Any]]:
    objects = state.get("objects") or {}
    result: list[dict[str, Any]] = []
    if not isinstance(ids, list):
        return result
    for object_id in ids:
        obj = objects.get(str(object_id), objects.get(object_id))
        if isinstance(obj, dict):
            result.append(obj)
    return result


def compact_observation(observation: dict[str, Any] | Game, seat: int | None = None) -> dict[str, Any]:
    """Return the compact seat view.

    Pass a [`Game`] and `seat` to use the native Rust observation. A dict from
    [`Game.observation`] is still reduced in Python for older callers.
    """
    if isinstance(observation, Game):
        if seat is None:
            raise ValueError("compact_observation(game, seat) requires a seat")
        return observation.compact_observation(seat)
    if seat is not None:
        observation = dict(observation)
        observation["seat"] = seat
    state = observation.get("state") or {}
    seat = int(observation.get("seat") or 0)
    players = []
    for player in state.get("players") or []:
        if not isinstance(player, dict):
            continue
        player_seat = int(player.get("id") or 0)
        hand_ids = player.get("hand") or []
        library_ids = player.get("library") or []
        graveyard_ids = player.get("graveyard") or []
        entry: dict[str, Any] = {
            "seat": player_seat,
            "life": player.get("life"),
            "hand_count": len(hand_ids) if isinstance(hand_ids, list) else 0,
            "library_count": len(library_ids) if isinstance(library_ids, list) else 0,
            "graveyard_count": len(graveyard_ids) if isinstance(graveyard_ids, list) else 0,
            "is_eliminated": bool(player.get("is_eliminated")),
        }
        if player_seat == seat:
            entry["hand"] = [
                name
                for name in (_card_name(obj) for obj in _zone_objects(state, hand_ids))
                if name
            ]
        players.append(entry)

    battlefield = []
    for obj in _zone_objects(state, state.get("battlefield") or []):
        battlefield.append(
            {
                "id": obj.get("id"),
                "name": obj.get("name"),
                "controller": obj.get("controller"),
                "tapped": obj.get("tapped"),
                "power": obj.get("power"),
                "toughness": obj.get("toughness"),
            }
        )

    return {
        "seat": seat,
        "acting_seats": list(observation.get("acting_seats") or []),
        "is_over": bool(observation.get("is_over")),
        "winner": observation.get("winner"),
        "turn": observation.get("turn"),
        "phase": observation.get("phase"),
        "waiting_for": (observation.get("waiting_for") or {}).get("type")
        if isinstance(observation.get("waiting_for"), dict)
        else observation.get("waiting_for"),
        "players": players,
        "battlefield": battlefield,
    }


class Env:
    """Seat-aware self-play loop over [`Engine`] / [`Game`]."""

    def __init__(
        self,
        engine: Engine,
        player: Any,
        opponent: Any,
        *,
        format: str = "Limited",
        seed: int = 42,
        first_player: int | None = 0,
        validate_deck: bool = True,
        fast_forward: bool = True,
    ) -> None:
        self.engine = engine
        self.player = player
        self.opponent = opponent
        self.format = format
        self.seed = seed
        self.first_player = first_player
        self.validate_deck = validate_deck
        self.fast_forward = fast_forward
        self.game: Game | None = None

    def reset(
        self,
        *,
        seed: int | None = None,
        first_player: int | None = None,
    ) -> tuple[dict[str, Any], list[GameAction], list[int]]:
        if seed is not None:
            self.seed = seed
        if first_player is not None:
            self.first_player = first_player
        self.game = self.engine.new_game(
            self.player,
            self.opponent,
            seed=self.seed,
            format=self.format,
            first_player=self.first_player,
            validate_deck=self.validate_deck,
        )
        return self._step_view()

    def observe(self, seat: int) -> dict[str, Any]:
        return self._require_game().compact_observation(seat)

    def legal_actions(self, seat: int | None = None) -> list[GameAction]:
        game = self._require_game()
        if seat is None:
            seats = game.acting_seats()
            if len(seats) != 1:
                raise ValueError(
                    f"legal_actions requires a seat when acting_seats={seats}"
                )
            seat = seats[0]
        return list(game.actions(seat))

    def step(
        self,
        action: GameAction | int,
        *,
        seat: int | None = None,
    ) -> tuple[dict[str, Any], list[GameAction], list[int], float, bool]:
        game = self._require_game()
        seats = game.acting_seats()
        if seat is None:
            if len(seats) != 1:
                raise ValueError(f"step requires a seat when acting_seats={seats}")
            seat = seats[0]
        legal = list(game.actions(seat))
        if isinstance(action, int):
            if action < 0 or action >= len(legal):
                raise IndexError(f"action index {action} is outside 0..{len(legal)}")
            chosen = legal[action]
        else:
            chosen = action
        self.game, _ = game.apply(seat, chosen, fast_forward=self.fast_forward)
        obs, actions, acting = self._step_view()
        done = self.game.is_over()
        reward = 0.0
        if done:
            winner = self.game.winner()
            if winner == 0:
                reward = 1.0
            elif winner == 1:
                reward = -1.0
        return obs, actions, acting, reward, done

    def clone(self) -> Env:
        copied = Env(
            self.engine,
            self.player,
            self.opponent,
            format=self.format,
            seed=self.seed,
            first_player=self.first_player,
            validate_deck=self.validate_deck,
            fast_forward=self.fast_forward,
        )
        if self.game is not None:
            copied.game = self.game.clone()
        return copied

    def _require_game(self) -> Game:
        if self.game is None:
            raise RuntimeError("call Env.reset() before using the environment")
        return self.game

    def _step_view(self) -> tuple[dict[str, Any], list[GameAction], list[int]]:
        game = self._require_game()
        acting = list(game.acting_seats())
        seat = acting[0] if acting else 0
        actions = list(game.actions(seat)) if acting else []
        return self.observe(seat), actions, acting
