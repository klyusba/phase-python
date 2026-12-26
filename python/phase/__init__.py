"""Python bindings for the phase.rs Magic: The Gathering rules engine."""

from phase._phase import (
    ActionResult,
    Agent,
    Engine,
    Game,
    GameAction,
    build_oracle_face,
    build_oracle_face_multi,
)
from phase.env import Env, compact_observation

__all__ = [
    "ActionResult",
    "Agent",
    "Engine",
    "Env",
    "Game",
    "GameAction",
    "build_oracle_face",
    "build_oracle_face_multi",
    "compact_observation",
]
