import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, expect, it } from "vitest";
import { JsonTree } from "./JsonTree";

afterEach(cleanup);

it("shows a long number with the digits it has, and a text with digits as it is", () => {
  const text = String.raw`{"id": 9007199254740993, "less": -12345678901234567890, "text": "a \" 9007199254740993", "part": 0.5}`;
  const { container } = render(() => <JsonTree text={text} />);
  const lines = [...container.querySelectorAll(".json-inside .json-line")].map((line) => line.textContent);
  expect(lines).toEqual([
    "id: 9007199254740993",
    "less: -12345678901234567890",
    String.raw`text: "a \" 9007199254740993"`,
    "part: 0.5",
  ]);
  expect(container.querySelectorAll(".json-number")).toHaveLength(3);
});
