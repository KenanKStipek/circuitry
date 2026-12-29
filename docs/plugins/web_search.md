# web_search

Searches the web with one of five engines. The first four give the same list of
results, so a document can change engines.

```yaml
- type: tool
  name: find
  provider: web_search
  params:
    query: "{{input.question}}"
    max_results: 5
    recency: month
```

`prime.find.value` is then a list, best result first:

```json
[
  {
    "title": "PyYAML",
    "url": "https://pyyaml.org",
    "text": "A YAML parser and emitter for Python.",
    "date": "2025-03-11T17:00:00"
  }
]
```

`text` is the service's snippet of the page, or what it gives of its content.
`date` is when the page was published or last changed, `null` when the service
doesn't say. A search that finds nothing is an empty list.

## Engines

| `engine` | What to set | Reference |
|---|---|---|
| `brave` | `BRAVE_API_KEY` | [Brave Search API](https://api-dashboard.search.brave.com/app/documentation/web-search/get-started) |
| `tavily` | `TAVILY_API_KEY` | [Tavily Search](https://docs.tavily.com/documentation/api-reference/endpoint/search) |
| `exa` | `EXA_API_KEY` | [Exa Search](https://docs.exa.ai/reference/search) |
| `searxng` | the address of your own server, no key | [SearXNG Search API](https://docs.searxng.org/dev/search_api.html) |
| `duckduckgo` | nothing | DuckDuckGo's Instant Answers: [not a web search](#duckduckgo) |

The keys are read from the environment only, `~/.config/circuitry/.env` included.

A document that names no `engine` gets, in this order:

1. `runtime.plugins.web_search.engine` in your config,
2. the first of Brave, Tavily and Exa whose key is set,
3. SearXNG, when its address is set,
4. `duckduckgo`.

`cof doctor` shows which one that is. `cof check` shows the engines a document
would use, and fails when one of them isn't set up.

### SearXNG

Its address comes from `params.base_url`, else from
`runtime.plugins.web_search.searxng.base_url`, else from `SEARXNG_URL`: the
server alone, such as `http://localhost:8080`, without `/search`. The server has
to give results as JSON, which is off by default. In its `settings.yml`:

```yaml
search:
  formats: [html, json]
```

Without that it answers HTTP 403, and the error says so.

## Params

<!-- params: web_search -->

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `query` | text | **an error** | What to look for. |
| `engine` | text | the one in your config, else the first whose key you have, else your SearXNG server, else `duckduckgo` | Who to ask. One of `brave`, `tavily`, `exa`, `searxng` or `duckduckgo`. |
| `max_results` | whole number | `5` | How many pages to give at most: 20 is the most with `brave` and `tavily`, 100 with `exa`. Only when `engine` is `brave`, `tavily`, `exa` or `searxng`. |
| `recency` | text | of any age | Only pages from the last day, week, month or year. One of `day`, `week`, `month` or `year`. Only when `engine` is `brave`, `tavily`, `exa` or `searxng`. |
| `include_domains` | list of texts | all sites | Only pages from these sites, such as `example.com`. Only when `engine` is `brave`, `tavily` or `exa`. |
| `exclude_domains` | list of texts | none | No pages from these sites. Only when `engine` is `brave`, `tavily` or `exa`. |
| `base_url` | text | the one in your config | The address of your SearXNG server. Without an `engine`, any address to ask. Only when `engine` is `searxng` or `duckduckgo`. |
| `query_param` | text | `q` | What an address of your own calls the text to look for. Only with `engine: duckduckgo`. |
| `extra_params` | mapping | none | More for the engine, by its own names, such as `country`. They win over the ones above. |

<!-- /params -->

`extra_params` win over the ones above, but `value` never has more than
`max_results`. `base_url` is the server of `searxng`; without an `engine`, or
with `duckduckgo`, it is [any address](#an-address-of-your-own), and
`query_param` goes with that address.

An option that an engine can't do is an error. `duckduckgo` can do none of
`max_results`, `recency`, `include_domains` and `exclude_domains`.

`meta.raw` holds the `engine`, the `url` that was asked, and the service's own
`reply`. A document from a library doesn't get a `url` that is one of your
settings.

## Where a key goes

A key is only sent to its own service.

- `base_url` with `brave`, `tavily` or `exa` is an error.
- A redirect is never followed.
- Only your own config can say that a service is somewhere else, for a gateway,
  for example. That goes for a document you run by path too: its `runtime:` block
  can choose the engine, but what it says about one of these three is ignored with
  a warning.

```json
{
  "runtime": {
    "plugins": {
      "web_search": {
        "engine": "brave",
        "brave": { "base_url": "https://gateway.example" }
      }
    }
  }
}
```

A key is on no command line, and it is taken out of everything the service sends
back.

## duckduckgo

DuckDuckGo's Instant Answers need no key, but they only answer some questions:
what something is, for example. For most others every field of the answer is
empty. The effect then succeeds with that answer and says so: in the log, in
`meta.warnings`, and as `warnings` on its `end` line in
[`--events`](../orchestration-reference.md#watching-a-run-cof-run---events).

`value` is the answer as DuckDuckGo gives it (`AbstractText`, `RelatedTopics`,
...), not a list of results.

## An address of your own

Without an `engine`, `base_url` can be any address that answers a GET. It gets
the query as `query_param`, and your `extra_params`, but never a key from the
environment. `value` is its reply: parsed when that is JSON, else the text.

```yaml
params:
  query: "{{input.question}}"
  base_url: https://search.example/api
  query_param: search
  extra_params: {limit: 3}
```

## Errors

An answer that isn't a 2xx fails the effect, with the status and what the service
said. After a 429 the error also has the service's `Retry-After`. `retries:` works
as for [every tool](../orchestration-reference.md#tool).

`web_search` needs the `network` capability, and `curl`. It isn't in
`electricity`.
