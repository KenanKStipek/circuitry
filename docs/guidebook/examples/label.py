import json
from pathlib import Path

from circuitry import CircuitryConfig, run_orchestration

SETTINGS = Path.home() / ".config/circuitry/config.json"


def label(issue):
    """The label that fits this issue best."""
    result = run_orchestration(
        orchestration_path="labels.yml",
        state={"open": [issue]},
        config=CircuitryConfig.from_dict(
            json.loads(SETTINGS.read_text())
        ),
    )
    return result.state["prime"]["labels"]["collected"]["value"][0]


if __name__ == "__main__":
    print(label("The import takes 400 ms on my machine"))
