# `notion` tool plugin: read and add rows in Notion

```bash
pip install "circuitry-cof[notion]"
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

| `mode` | Params | `value` |
| --- | --- | --- |
| `query_database` (default) | `database_id` or `data_source_id`; optional `filter`, `sorts`, `page_size` (100) | the list of rows, one page of them |
| `create_page` | `parent_id` (a database's id) or `data_source_id`; `properties` | the new page |
| `get_page` | `page_id` | the page |
| `search` | optional `query`, `page_size` (100) | the list of what was found |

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
