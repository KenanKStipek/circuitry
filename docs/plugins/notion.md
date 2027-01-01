# `notion` tool plugin: read and add rows in Notion

It needs the library `notion-client`: `cof info tool:notion` has the command that
adds it to your `cof`.

```bash
export NOTION_TOKEN=...   # an integration's token, from https://www.notion.so/my-integrations
```

The token is read from the environment only, never from a document. Share each
database with the integration in Notion, or it won't find it. electricity
doesn't run this plugin; a document with `provider: notion` runs on `cof` only.

```yaml
- type: tool
  name: open_tasks
  provider: notion
  params:
    mode: query_database
    database_id: "{{input.tasks_database}}"
    filter: {property: Done, checkbox: {equals: false}}
```

## Modes

| `mode` | `value` |
| --- | --- |
| `query_database` (default) | the list of rows, one page of them |
| `create_page` | the new page |
| `get_page` | the page |
| `search` | the list of what was found |

<!-- params: notion -->

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `query_database` | What to do. One of `query_database`, `get_page`, `create_page` or `search`. |
| `database_id` | text | `query_database` | see below | Which database, by its id: the long number in its address. |
| `parent_id` | text | `create_page` | see below | Which database to add the row to, by its id. |
| `data_source_id` | text | `query_database`, `create_page` | see below | Which data source, by its id. Only a database with several of them needs it. It takes notion-client 2.6 or later. |
| `page_id` | text | `get_page` | **an error** | Which page, by its id. |
| `properties` | mapping | `create_page` | **an error** | What to write in each column, in the form that Notion's API has for it. |
| `query` | text | `search` | everything | What the title has in it. |
| `filter` | mapping | `query_database` | all of them | Which rows to give, in the form that Notion's API has for it. |
| `sorts` | list of mappings | `query_database` | Notion's own | In what order, in the form that Notion's API has for it. |
| `page_size` | whole number | `query_database`, `search` | `100` | How many to give at most; Notion allows 100. |

In `query_database`, `data_source_id` or `database_id` has to be there. The first one that is there counts.

In `create_page`, `data_source_id` or `parent_id` has to be there. The first one that is there counts.

<!-- /params -->

`filter`, `sorts` and `properties` are in Notion's own format.

## Databases and data sources

Since version 2025-09-03 of Notion's API, a database holds one or more data
sources, and its rows belong to one of them. `notion-client` uses that version
from 2.6 on, so also in 3.

- **With a database's id** (`database_id`, or `parent_id` for `create_page`), the
  plugin first asks Notion for the database's data source. If it has several, the
  step fails, and the error lists the name and id of each.
- **With `data_source_id`**, that data source is used and nothing is looked up. It
  wins over a database's id given next to it. An integration that may add content
  but not read it needs this for `create_page`, because the lookup is a read.

What else is different with `notion-client` 2.6 or later:

- `search` finds data sources (`object: data_source`) where it found databases.
- The `parent` of a row that `get_page` returns names its data source.

Versions 2.0 to 2.5 of `notion-client` still work, without a lookup. They don't
know data sources: a step with `data_source_id` fails and says to upgrade, and
Notion itself refuses a database that has several.
