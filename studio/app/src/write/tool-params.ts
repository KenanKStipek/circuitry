import type { Completion } from "@codemirror/autocomplete";
import type { Key_Serialize as Key, ParamCondition, ToolParam_Serialize as ToolParam } from "../core/bindings";
import type { Entry } from "./yaml-place";

/** What a step gives its tool already. */
export type Given = {
  /** The parameters beside the one that is written. */
  others: Entry[];
  step: Entry[];
  /** All parameters of the tool. */
  known: Key[];
};

/** These keys of a step are parameters, too, for a tool that has them. */
const OF_THE_STEP = ["prompt", "model"];

const isOpen = (value: string) => value.includes("{{");
const listed = (names: string[], last: string) =>
  names.length < 2 ? names.join("") : `${names.slice(0, -1).join(", ")} ${last} ${names.at(-1)}`;

/** The mode of the step, by the rules of the check: none where only the run says it, or for one that isn't there. */
function modeOf({ others, known }: Given): string | null {
  const key = known.find(({ param }) => param?.is_mode);
  if (!key) return null;
  const written = others.find((entry) => entry.key === key.name)?.value;
  if (!written) return key.param!.default;
  return key.values.find(({ text }) => text === written.toLowerCase())?.text ?? null;
}

/** How a parameter is offered: those that the step needs first, then what counts in its mode, then the rest. */
export function paramOption(param: ToolParam, key: Key, place: number, given: Given): Partial<Completion> {
  const { others, step, known } = given;
  const mode = modeOf(given);
  const isIn = (modes: string[]) => modes.length === 0 || (mode !== null && modes.includes(mode));
  const isGiven = (name: string) =>
    others.some(({ key }) => key === name) || (OF_THE_STEP.includes(name) && step.some(({ key }) => key === name));
  /** `null` where only the run or the tool says it. */
  const holds = (when: ParamCondition): boolean | null => {
    if (when.values.length === 0) return isGiven(when.param);
    const written = others.find(({ key }) => key === when.param)?.value;
    const value = written || known.find(({ name }) => name === when.param)?.param?.default;
    return !value || isOpen(value) ? null : when.values.includes(value.toLowerCase());
  };

  /** One that is true or false only takes the place of another when it is true. */
  const isInstead = (name: string) => {
    const isBool = known.find((key) => key.name === name)?.values.some(({ text }) => text === "true");
    return isBool ? others.some(({ key, value }) => key === name && value.toLowerCase() === "true") : isGiven(name);
  };

  const groups = param.one_of.filter(({ modes }) => isIn(modes));
  const instead = groups.filter(({ all_count }) => !all_count).flatMap(({ others }) => others.filter(isInstead));
  const isLeftOut = instead.length > 0 || (param.only_with !== null && holds(param.only_with) === false);
  const counts = isIn(param.modes) && !isLeftOut;
  const group = groups.find(({ needed, others }) => needed && !others.some(isGiven));
  const isNeeded =
    key.required || (mode !== null && param.needed_in.includes(mode)) || (!!param.needed_with && holds(param.needed_with));
  // What `params_json` brings is known when the step runs, and `prompt` can be beside `params`.
  const canBeMissing = !isGiven(key.name) && !step.some(({ key }) => key === "params_json");
  const isRequired = counts && canBeMissing && (isNeeded || !!group);

  const words = [
    isRequired && (isNeeded || !group ? "required" : `required, or ${listed(group.others, "or")}`),
    param.kind,
    !isIn(param.modes) && `only in ${listed(param.modes, "and")}`,
    isIn(param.modes) && isLeftOut && (instead.length > 0 ? `not with ${instead[0]}` : onlyWith(param.only_with!)),
  ];
  const standard = param.default_about ?? param.default;
  return {
    boost: isRequired ? 2 : counts ? 1 : 0,
    // The table has them in the order in which one needs them.
    sortText: String(place).padStart(3, "0"),
    detail: words.filter(Boolean).join(" · "),
    info: [key.about, standard && `Default: ${standard}`].filter(Boolean).join("\n"),
  };
}

const onlyWith = ({ param, values }: ParamCondition) =>
  values.length === 0 ? `only with ${param}` : `only when ${param} is ${listed(values, "or")}`;
