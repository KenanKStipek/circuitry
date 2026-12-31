from __future__ import annotations

import re
from pathlib import Path

import circuitry
import circuitry.adapters as adapters
from circuitry.core.cel_eval import evaluate_cel

README_PATH = Path("README.md")
API_REFERENCE_PATH = Path("docs/api-reference.md")
ORCHESTRATION_REFERENCE_PATH = Path("docs/orchestration-reference.md")
BUNDLED_ORCHESTRATION_REFERENCE_PATH = Path(
    "src/circuitry/bundled/docs/orchestration-reference.md"
)


def _read(path: Path) -> str:
    return path.read_text(encoding="utf-8")


def test_readme_includes_validation_and_verification() -> None:
    readme = _read(README_PATH)
    assert "cof check" in readme
    assert "result.ok" in readme


def test_api_reference_symbols_match_public_exports() -> None:
    api_doc = _read(API_REFERENCE_PATH)

    top_level_symbols = [
        "CircuitryConfig",
        "CircuitryExecutionError",
        "RunResult",
        "inspect_divergence_paths",
        "inspect_orchestration",
        "run_orchestration",
        "run_shared_orchestration",
        "validate_orchestration",
    ]
    for symbol in top_level_symbols:
        assert hasattr(circuitry, symbol), f"Missing top-level symbol: {symbol}"
        assert f"`{symbol}`" in api_doc, f"API doc missing symbol: {symbol}"

    assert hasattr(adapters, "build_adapter")
    assert "`build_adapter`" in api_doc


def test_the_bundled_docs_match_docs() -> None:
    bundled = Path("src/circuitry/bundled/docs")
    copies = sorted(bundled.rglob("*.md"))
    listed = Path("scripts/sync-bundled-docs.py").read_text(encoding="utf-8")
    assert len(copies) == listed.count('.md",\n')
    for copy in copies:
        assert f'    "{copy.relative_to(bundled).as_posix()}",\n' in listed
        source = Path("docs") / copy.relative_to(bundled)
        assert copy.read_bytes() == source.read_bytes(), (
            f"{copy} is out of sync with {source}: run scripts/sync-bundled-docs.py"
        )


def test_bundled_orchestration_reference_matches_docs() -> None:
    source = _read(ORCHESTRATION_REFERENCE_PATH)
    bundled = _read(BUNDLED_ORCHESTRATION_REFERENCE_PATH)
    assert bundled == source, (
        "src/circuitry/bundled/docs/orchestration-reference.md is out of sync "
        "with docs/orchestration-reference.md — run scripts/sync-bundled-docs.py"
    )


def test_the_reference_says_that_a_step_cannot_change_the_id_of_its_run() -> None:
    """What `test_every_program_knows_the_run_that_started_it` sees both engines do."""
    [paragraph] = [each for each in _read(ORCHESTRATION_REFERENCE_PATH).split("\n\n") if "`CIRCUITRY_RUN_ID`" in each]
    assert paragraph.endswith("The step's own `env` can't change it.")


def test_the_reference_says_everywhere_that_a_resume_keeps_the_passes_and_branches_of_a_tree() -> None:
    """Three sections speak of it: `--resume`, what a signal stops, and `--until`."""
    text = _read(ORCHESTRATION_REFERENCE_PATH)
    paragraphs = [" ".join(paragraph.split()) for paragraph in text.split("\n\n")]
    [stopping] = [p for p in paragraphs if p.startswith("**Stopping a parallel step promptly.**")]
    assert "A `dynamic` with `flow: tree` keeps what its branches have done" in stopping
    assert "A **named** `loop` with `flow: tree` keeps what its passes did in the same way." in stopping
    assert "One without a name begins again as a whole." in stopping
    [shared] = [p for p in paragraphs if "branches that have a step's name in common begin again, also one" in p]
    assert "That counts for steps in an `if` or a loop without a name, too" in shared
    assert "[begin again](#branches-that-share-a-name)" in stopping
    [after_until] = [p for p in paragraphs if p.startswith("**To go on after `--until`**")]
    assert "a loop without a name begins again" in after_until
    assert "flow: tree" not in after_until


def test_the_reference_says_what_a_condition_on_a_disabled_step_gives() -> None:
    text = _read(ORCHESTRATION_REFERENCE_PATH)
    passage = " ".join(text.split("**Downstream coherence.**")[1].split("A run with no `--profile`")[0].split())
    false_ones, _, true_one = passage.partition("Only a comparison with the word `null` [has an answer](#cel-null): ")
    assert true_one == "`state.prime.goal.value == null` is `True`."

    state = {"prime": {"goal": {"value": None}}}
    conditions = re.findall(r"\(`([^`]*state\.prime\.goal\.value[^`]*)`\)", false_ones)
    assert len(conditions) == 3
    assert [evaluate_cel(condition, state) for condition in conditions] == [False] * 3
    assert evaluate_cel("state.prime.goal.value == null", state) is True
