import { dynamic } from "@solidjs/web";
import { createMemo, For, Show } from "solid-js";
import { useStudio } from "../studio";
import { markdown, type Block, type Inline } from "./read-markdown";

/** What a model wrote, as Markdown without HTML. While it is written only the block that changes is drawn again. */
export function Markdown(props: { text: string; isWriting?: boolean }) {
  const blocks = createMemo(() => markdown(props.text));
  return (
    <div class="prose">
      <Blocks blocks={blocks()} />
      <Show when={props.isWriting}>
        <span class="caret" aria-hidden="true" />
      </Show>
    </div>
  );
}

function Blocks(props: { blocks: Block[] }) {
  return (
    <For each={props.blocks} keyed={false}>
      {(block) => {
        // The same block is the same object to what shows it, however often the text was read.
        const same = createMemo(() => block(), { equals: (one, other) => JSON.stringify(one) === JSON.stringify(other) });
        return <OneBlock block={same()} />;
      }}
    </For>
  );
}

function OneBlock(props: { block: Block }) {
  const as = <K extends Block["kind"]>(kind: K) =>
    (props.block.kind === kind ? props.block : undefined) as Extract<Block, { kind: K }> | undefined;
  const items = ({ items }: Extract<Block, { kind: "list" }>) => (
    <For each={items} keyed={false}>
      {(item) => (
        <li class={{ todo: item().done !== null }}>
          <Show when={item().done !== null}>
            <span role="img" aria-label={item().done ? "done" : "not done"}>
              {item().done ? "☑" : "☐"}
            </span>
          </Show>
          <Blocks blocks={item().blocks} />
        </li>
      )}
    </For>
  );
  return (
    <>
      <Show when={as("paragraph")}>
        {(block) => (
          <p>
            <Inlines inlines={block().inside} />
          </p>
        )}
      </Show>
      <Show when={as("heading")}>
        {(block) => {
          // The page has headings of its own, so these begin below them.
          const Heading = dynamic(() => (["h4", "h5", "h6"] as const)[Math.min(block().level, 3) - 1]);
          return (
            <Heading class={`prose-heading level-${block().level}`}>
              <Inlines inlines={block().inside} />
            </Heading>
          );
        }}
      </Show>
      <Show when={as("code")}>
        {(block) => (
          <pre>
            <code>{block().text}</code>
          </pre>
        )}
      </Show>
      <Show when={as("quote")}>
        {(block) => (
          <blockquote>
            <Blocks blocks={block().blocks} />
          </blockquote>
        )}
      </Show>
      <Show when={as("list")}>
        {(block) => (
          <Show when={block().start !== null} fallback={<ul>{items(block())}</ul>}>
            <ol start={block().start ?? 1}>{items(block())}</ol>
          </Show>
        )}
      </Show>
      <Show when={as("table")}>
        {(block) => (
          <table>
            <thead>
              <tr>
                <For each={block().head}>
                  {(cell) => (
                    <th>
                      <Inlines inlines={cell} />
                    </th>
                  )}
                </For>
              </tr>
            </thead>
            <tbody>
              <For each={block().rows}>
                {(row) => (
                  <tr>
                    <For each={row}>
                      {(cell) => (
                        <td>
                          <Inlines inlines={cell} />
                        </td>
                      )}
                    </For>
                  </tr>
                )}
              </For>
            </tbody>
          </table>
        )}
      </Show>
      <Show when={as("rule")}>
        <hr />
      </Show>
    </>
  );
}

function Inlines(props: { inlines: Inline[] }) {
  const studio = useStudio();
  const inside = (inlines: Inline[]) => <Inlines inlines={inlines} />;
  return (
    <For each={props.inlines}>
      {(inline) => {
        switch (inline.kind) {
          case "text":
            return inline.text;
          case "code":
            return <code>{inline.text}</code>;
          case "break":
            return <br />;
          case "link":
            return (
              // Not an `href` that the window could follow: the app opens it in the system's browser.
              <button type="button" class="prose-link" role="link" title={inline.url} onClick={() => studio.openLink(inline.url)}>
                {inside(inline.inside)}
              </button>
            );
          case "strong":
            return <strong>{inside(inline.inside)}</strong>;
          case "em":
            return <em>{inside(inline.inside)}</em>;
          case "del":
            return <del>{inside(inline.inside)}</del>;
        }
      }}
    </For>
  );
}
