"""What ``cof eval`` is about to do, worked out before the first run: with which models, how
many prompts at least, and where they go."""

from __future__ import annotations

from collections.abc import Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import TYPE_CHECKING, Any
from urllib.parse import urlsplit

import yaml  # type: ignore[import-untyped]

from ..core.document_text import DocumentText
from .check import Checked, stand_ins_of
from .secrets import Secrets
from .steps import Step

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..cli.config import CircuitryConfig
    from ..cli.effective_settings import EffectiveSettings

__all__ = ["CannotStart", "Column", "Plan", "Settings", "make_plan", "pick_models", "request_of"]

#: How many runs at the same time, if prompts leave this computer.
_AT_ONCE = 4
#: Where an adapter keeps the address that it calls.
_ADDRESSES = ("base_url", "expo_url", "endpoint", "api_base")


class CannotStart(Exception):
    """Nothing has run, and why. One sentence for each reason."""

    def __init__(self, *reasons: str) -> None:
        super().__init__("\n".join(reasons))


@dataclass(frozen=True)
class Settings:
    """What a run has beside the document: the same for all of them."""

    config: CircuitryConfig
    skip_preflight: bool = False
    allow_capabilities: frozenset[str] | None = None


@dataclass(frozen=True)
class Column:
    """One of the models that are compared. None is what the document has anyway."""

    name: str
    adapter: str | None
    model: str | None
    #: The adapters that prompts go to, and for each the name of the place if that isn't
    #: this computer.
    places: dict[str, str | None] = field(default_factory=dict)
    #: With its adapter, however it was given: for results that are compared later.
    full_name: str = ""


@dataclass(frozen=True)
class Plan:
    checked: Checked
    columns: tuple[Column, ...]
    repeat: int
    at_once: int
    #: Whether a prompt can run at all.
    asks_a_model: bool
    fewest_prompts: int
    #: What only a run knows, and with it where the prompts of that go.
    only_runs_know: tuple[str, ...]
    #: The steps that run the program of an agent, which sends prompts of its own.
    agents: tuple[str, ...]
    #: The steps with a model of their own, which none of the columns changes.
    keep_their_model: tuple[str, ...]
    #: Prompts that run each time although the runs end before them, and that no case
    #: looks at.
    nobody_measures: tuple[str, ...]
    #: What is taken for a model of the adapter that is set, although it looks like one of
    #: another.
    no_adapters: tuple[str, ...]
    #: What can't be had, and isn't needed.
    warnings: tuple[str, ...]
    #: As the runs have it: its secrets must not be shown.
    runtime: Mapping[str, Any]

    @property
    def runs(self) -> int:
        return len(self.checked.evals.cases) * len(self.columns) * self.repeat

    @property
    def leaves(self) -> dict[str, str]:
        """The adapters whose prompts leave this computer, and where they go."""
        return {
            adapter: place
            for column in self.columns
            for adapter, place in column.places.items()
            if place is not None
        }

    @property
    def may_leave(self) -> bool:
        """Whether a prompt leaves this computer, or nobody can say that none does."""
        return bool(self.leaves or self.only_runs_know or self.agents)


def pick_models(
    given: Sequence[str], config: CircuitryConfig, orch: Mapping[str, Any]
) -> tuple[Column, ...]:
    """A column for each of *given*, ``<adapter>/<model>`` or a model of the adapter that
    is set; or one for what the document has anyway."""
    from ..adapters.factory import is_known_adapter

    runtime = _effective(config, orch, Column("", None, None)).runtime
    columns = []
    for name in dict.fromkeys(each.strip() for each in given):
        adapter, _, model = name.partition("/")
        if is_known_adapter(adapter, runtime):
            if not model:
                raise CannotStart(f"{name!r} is an adapter: write {adapter}/<model>")
            columns.append(Column(name, adapter.strip().lower(), model))
        elif not name:
            raise CannotStart("A model needs a name")
        else:
            columns.append(Column(name, None, name))
    if not columns:
        settings = _effective(config, orch, Column("", None, None))
        return (Column(settings.model or settings.adapter or "", None, None),)
    if len({column.adapter for column in columns}) == 1:
        columns = [replace(column, name=column.model or column.name) for column in columns]
    return tuple(columns)


def make_plan(
    checked: Checked,
    columns: Sequence[Column],
    settings: Settings,
    *,
    repeat: int,
    at_once: int | None,
    models_are_given: bool,
) -> Plan:
    """Looks at everything that a run would stumble over, so that nothing has been paid
    when it is said."""
    asks = any(each.can_ask_a_model for each in checked.reaches)
    if not asks:
        # The model makes no difference.
        columns = columns[:1]
    if not any(each.can_vary for each in checked.reaches):
        repeat = 1
    prompts = {id(step): step for each in checked.reaches for step in each.prompts}
    if asks:
        columns = [_known(each, settings.config, checked.orch, prompts.values()) for each in columns]
    else:
        columns = [replace(each, name="no model") for each in columns]
    warnings = list(checked.not_proven)
    if not settings.skip_preflight:
        for column in columns:
            warnings += _preflight(checked, column, settings.config, asks)
    _check_cases(checked, columns[0], settings)
    leaves = any(place is not None for column in columns for place in column.places.values())
    own = [step for step in prompts.values() if models_are_given and _own_model(step)]
    fewest = sum(each.fewest for each in checked.reaches) * repeat * len(columns)
    return Plan(
        checked=checked,
        columns=tuple(columns),
        repeat=repeat,
        at_once=at_once or (_AT_ONCE if leaves else 1),
        asks_a_model=asks,
        fewest_prompts=fewest,
        only_runs_know=_only_runs_know(
            checked, settings.config, any(step.kind == "prompt" for step in prompts.values())
        ),
        agents=_agents(checked),
        keep_their_model=tuple(dict.fromkeys(f"{_label(s)} ({_own_model(s)})" for s in own)),
        nobody_measures=_nobody_measures(checked),
        no_adapters=tuple(_no_adapters(columns, settings.config, checked.orch)) if asks else (),
        warnings=tuple(dict.fromkeys(warnings)),
        runtime=_effective(settings.config, checked.orch, columns[0]).runtime or {},
    )


def _label(step: Step) -> str:
    if step.name is not None:
        return step.path
    return f"the {step.kind} in {step.path}" if step.path else f"the {step.kind} without a name"


def _effective(
    config: CircuitryConfig, orch: Mapping[str, Any], column: Column
) -> EffectiveSettings:
    """As ``run()`` resolves them."""
    from ..cli.effective_settings import resolve_effective_settings

    return resolve_effective_settings(
        cfg=config,
        orch=dict(orch),
        cli_model=column.model,
        cli_adapter=column.adapter,
        trust_document=True,
    )


def _own_model(step: Step) -> str | None:
    """The model, or the adapter, that the step itself names."""
    for holder in (step.effect, step.effect.get("if"), step.effect.get("while")):
        if isinstance(holder, Mapping):
            both = (holder.get("provider"), holder.get("model"))
            named = [each for each in both if isinstance(each, str) and each.strip()]
            if named and step.kind != "tool":
                return "/".join(named)
    return None


def _no_adapters(
    columns: Iterable[Column], config: CircuitryConfig, orch: Mapping[str, Any]
) -> Iterator[str]:
    for column in columns:
        before, slash, _ = (column.model or "").partition("/")
        if column.adapter is None and slash:
            taken_by = _effective(config, orch, column).adapter
            yield (
                f"{before!r} is no adapter, so {column.model} is taken as a model of {taken_by}."
            )


def _nobody_measures(checked: Checked) -> tuple[str, ...]:
    from ..core.cel_eval import state_paths
    from ..core.stand_in import path_without_passes

    read = [
        path_without_passes(path.removeprefix("state.")) + "."
        for case in checked.evals.cases
        for expr in case.expect
        for path in state_paths(expr)
    ]
    if checked.evals.until is None:
        return ()
    steps = {step.path: step for each in checked.reaches for step in each.prompts_of_cleanup}
    return tuple(
        path
        for path, step in steps.items()
        if step.name is not None and not any(each.startswith(f"{path}.") for each in read)
    )


# Where the prompts go


def _only_runs_know(
    checked: Checked, config: CircuitryConfig, has_prompts: bool
) -> tuple[str, ...]:
    """Each as it goes on after "Only a run knows". A prompt in there can name any adapter."""
    steps = dict.fromkeys(_label(step) for each in checked.reaches for step in each.open)
    known = [f"all that is in {', '.join(steps)}"] if steps else []
    settings = _effective(config, checked.orch, Column("", None, None)).complexity
    if has_prompts and settings.decomposition.enabled:
        known.append("how a model splits up a prompt (runtime.complexity.decomposition)")
    return tuple(known)


def _agents(checked: Checked) -> tuple[str, ...]:
    steps = (step for each in checked.reaches for step in each.for_real if step.is_agent)
    return tuple(dict.fromkeys(map(_label, steps)))


def _known(
    column: Column, config: CircuitryConfig, orch: Mapping[str, Any], prompts: Iterable[Step]
) -> Column:
    """*column* with the places that its prompts go to."""
    effective = _effective(config, orch, column)
    runtime = effective.runtime or {}
    of_the_run = {effective.model or ""}
    if effective.sources.get("model") == "router":
        of_the_run |= {band.model for band in effective.complexity.routing.bands}
    asked: dict[str, set[str]] = {}
    if effective.adapter:
        asked[effective.adapter.strip().lower()] = set(of_the_run)
    for step in prompts:
        for adapter, model in _asks(step):
            models = {model} if model else of_the_run
            asked.setdefault((adapter or effective.adapter or "").strip().lower(), set()).update(
                models
            )
    places = {name: _place(name, models, runtime) for name, models in asked.items() if name}
    full_name = "/".join(filter(None, (effective.adapter, effective.model)))
    return replace(column, places=places, full_name=full_name)


def _asks(step: Step) -> Iterator[tuple[str, str]]:
    """Each adapter and model that a prompt names itself. An empty text is the run's."""
    effect = step.effect
    own = ""
    for holder in (effect, effect.get("if"), effect.get("while")):
        if isinstance(holder, Mapping) and isinstance(holder.get("model"), str):
            own = own or str(holder["model"])
    if step.kind != "prompt":
        yield "", "" if step.kind == "tool" else own
        return
    yield "", own
    fallbacks = effect.get("provider_fallbacks")
    for token in [effect.get("provider"), *(fallbacks if isinstance(fallbacks, list) else ())]:
        if isinstance(token, str) and token.strip():
            adapter, _, model = token.partition(":")
            yield adapter, model.strip() or own


def _place(name: str, models: set[str], runtime: dict[str, Any]) -> str | None:
    """Where the prompts for the adapter *name* go. None if they stay on this computer."""
    from ..adapters.claude_code import ClaudeCodeAdapter
    from ..adapters.factory import build_adapter
    from ..adapters.ollama import OllamaAdapter
    from ..adapters.pi import PiAdapter
    from ..adapters.scripted import ScriptedAdapter
    from ..plugins.systemone import is_loopback_host

    try:
        adapter = build_adapter(adapter_name=name, runtime=runtime)
    except (RuntimeError, ValueError):
        # Nothing is ready, and the check of that says so.
        return "an unknown place"
    if isinstance(adapter, ScriptedAdapter):
        return None
    if isinstance(adapter, (PiAdapter, ClaudeCodeAdapter)):
        return f"wherever the program {Path(adapter.binary).name} sends them"
    for key in _ADDRESSES:
        address = getattr(adapter, key, None)
        if not isinstance(address, str) or not address:
            continue
        host = urlsplit(address if "//" in address else f"//{address}").hostname or address
        if not is_loopback_host(host):
            return host
        if isinstance(adapter, OllamaAdapter) and any(map(_runs_in_the_cloud, models)):
            return "ollama.com"
        return None
    return "its provider"


def _runs_in_the_cloud(model: str) -> bool:
    """Whether the Ollama on this computer hands the prompts for *model* on to the servers
    of its maker (``gpt-oss:120b-cloud``)."""
    _, colon, tag = model.rpartition(":")
    return bool(colon) and tag.endswith("cloud")


# What would stop the runs


def _preflight(
    checked: Checked, column: Column, config: CircuitryConfig, asks: bool
) -> list[str]:
    """What isn't ready of what the runs need, as ``cof run`` says it: without the steps
    that have a stand-in, and those that no run gets to. Returns what they can do without."""
    from ..cli.runtime_shim import (
        classify_preflight_results,
        format_preflight_errors,
        format_preflight_warnings,
        image_asset_warnings,
        preflight,
        preflight_runtime,
    )

    effective = _effective(config, checked.orch, column)
    runs = {id(step) for each in checked.reaches for step in each.runs}
    orch = checked.root.as_document(runs)
    orch.pop("adapter", None)
    if asks and effective.adapter:
        orch["adapter"] = effective.adapter
    runtime = preflight_runtime(config.runtime, effective.runtime)
    runtime.pop("record_to", None)  # No run here writes anything down.
    path = checked.evals.document
    document = DocumentText(
        yaml.safe_dump(orch, allow_unicode=False).encode("utf-8"), Path("steps.yml"), path
    )
    results = preflight(document, replace(config, plugins=[]), runtime=runtime)
    hard, soft = classify_preflight_results(
        document, results, runtime, run_adapter=effective.adapter
    )
    errors = format_preflight_errors(hard)
    if errors:
        which = f"{column.name}: " if column.model is not None else ""
        raise CannotStart(
            *(f"{which}{error}" for error in errors),
            "--skip-preflight leaves out this check.",
        )
    images = image_asset_warnings(
        orch, default_adapter=effective.adapter, runtime_cfg=effective.runtime
    )
    return [*format_preflight_warnings(soft), *images]


def _check_cases(checked: Checked, column: Column, settings: Settings) -> None:
    """An input that is missing, or of a wrong kind, and whatever else a run refuses."""
    from ..cli.runtime_shim import run

    wrong = []
    for number, case in enumerate(checked.evals.cases):
        result = run(
            request_of(checked, number, column, settings, validate_only=True, until_path=None)
        )
        if not result.ok:
            secrets = Secrets(case.inputs, _effective(settings.config, checked.orch, column).runtime)
            wrong.append(f"The case {case.name!r} can't run: {secrets.hidden(result.error)}")
    if wrong:
        raise CannotStart(*wrong)


def request_of(
    checked: Checked, case: int, column: Column, settings: Settings, **more: Any
) -> Any:
    """One run of a case with a model."""
    from ..cli.runtime_shim import RunRequest

    evals = checked.evals
    request: dict[str, Any] = {
        "orchestration_path": evals.document,
        "state_path": None,
        "out_path": None,
        "dry_run": False,
        "validate_only": False,
        "initial_state": {"input": dict(evals.cases[case].inputs)},
        "config": settings.config,
        "skip_preflight": True,
        "no_ask": True,
        "adapter_override": column.adapter,
        "model_override": column.model,
        "trust_document": True,
        "allow_capabilities": settings.allow_capabilities,
        "until_path": checked.until,
        "stand_ins": stand_ins_of(evals, evals.cases[case]),
        "leaves_no_trace": True,
        "rules_are_proven": True,
    }
    return RunRequest(**{**request, **more})
