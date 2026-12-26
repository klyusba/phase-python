from pathlib import Path

from phase import Agent, Engine, Env

FIXTURE = Path(__file__).resolve().parent / "fixtures" / "forest.json"

engine = Engine.from_path(str(FIXTURE))
game = engine.new_game(
    player=["Forest"] * 60,
    opponent=["Forest"] * 60,
    seed=42,
    first_player=0,
)

assert game.acting_seats() == [0, 1]
actions = game.actions(0)
game, result = game.apply(0, actions[0])

saved = game.state()
resumed = engine.load_game(saved)
actions = resumed.actions(1)

agent = Agent("Easy")
choice = agent.choose_action(game, 1)
attackers = agent.choose_attackers(game, 0)
blockers = agent.choose_blockers(game, 0)
score = agent.evaluate_state(game, 0)

env = Env(engine, ["Forest"] * 60, ["Forest"] * 60, format="Standard")
obs, legal, seats = env.reset()
assert seats == [0, 1]
assert obs["players"][0]["hand"]
