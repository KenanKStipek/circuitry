<!-- Written by scripts/generate-guidebook-appendices.py. Edit it there. -->

# Catalog

Every tool, adapter and recorder that comes with Circuitry. `cof list --extensions` prints the same lists for the version you have, and `cof doctor` says which of them are ready to use on your computer.

## Tools

A `tool` step names one of these as its `provider`; [Tools](05-tools.md) shows how. The last column is what using the tool can do on your computer, which a document that isn't your own has to ask for: [Trust](12-trust.md#when-you-are-asked) explains it. An empty cell means that the tool needs no permission. A few tools need more for some of their parameters, for instance `fs-read` to read a file. [Tools and their parameters](../tools.md) has what each one takes.

### Values and text

| Tool | What it does | Needs |
| --- | --- | --- |
| `awk` | runs an `awk` program over text | `shell` |
| `base64` | encodes and decodes Base64 |  |
| `cel` | computes a value with a CEL expression |  |
| `clock` | tells the time |  |
| `diff_patch` | compares two texts, or applies a patch | `shell` |
| `hash` | computes a checksum |  |
| `hex` | encodes and decodes hexadecimal |  |
| `json` | reads, writes and picks from JSON |  |
| `math` | works out an arithmetic expression |  |
| `regex` | searches or replaces with a regular expression |  |
| `sed` | runs a `sed` script over text | `shell` |
| `uuid` | makes a unique identifier |  |
| `validate_yaml` | checks a Circuitry document |  |

### Files and archives

| Tool | What it does | Needs |
| --- | --- | --- |
| `7z` | packs and unpacks 7-Zip archives | `shell` |
| `csv` | reads and writes CSV |  |
| `fs` | reads, writes, lists and deletes files | `fs-write` |
| `gzip` | compresses and expands gzip | `fs-write` |
| `tar` | packs and unpacks tar archives | `fs-write` |
| `zip` | packs and unpacks zip archives | `fs-write` |

### Code

| Tool | What it does | Needs |
| --- | --- | --- |
| `docker` | runs `docker` | `shell`, `network` |
| `gh` | runs `gh`, GitHub's command line | `shell`, `network` |
| `git` | runs `git` | `shell`, `network` |
| `kubectl` | runs `kubectl` | `shell`, `network` |
| `linter` | runs `ruff` or `eslint` | `shell` |
| `pytest` | runs `pytest` | `shell` |
| `ripgrep` | searches files with `rg` | `shell` |

### Programs, agents and other tools

| Tool | What it does | Needs |
| --- | --- | --- |
| `agent` | gives a task to pi or Claude Code | `shell`, `fs-write`, `network` |
| `ask` | asks a person a question, and waits for the answer | `ask` |
| `mcp` | calls a tool on an MCP server | `network` |
| `python_eval` | evaluates restricted Python | `python_eval` |
| `service` | starts a background process, and stops it | `shell`, `network` |
| `shell` | runs one program from a list of allowed ones | `shell` |

### The internet

| Tool | What it does | Needs |
| --- | --- | --- |
| `http` | sends a request, or downloads a file | `network` |
| `playwright` | drives a browser | `network` |
| `rss` | reads an RSS or Atom feed | `network` |
| `screenshot` | takes a picture of a web page | `fs-write`, `network` |
| `weather` | looks up the weather | `network` |
| `web_fetch` | reads the main text of a web page | `network` |
| `web_search` | searches the web | `network` |
| `webhook` | posts to a webhook | `network` |
| `wikipedia` | reads a Wikipedia article | `network` |
| `yt_dlp` | downloads video and audio with `yt-dlp` | `shell`, `network` |

### Messages and services

| Tool | What it does | Needs |
| --- | --- | --- |
| `discord` | posts to Discord | `network` |
| `email_smtp` | sends an email | `network` |
| `gcalendar` | reads and writes Google Calendar | `network` |
| `gdrive` | reads and writes Google Drive | `fs-write`, `network` |
| `github` | uses GitHub's API | `network` |
| `jira` | reads and writes Jira | `network` |
| `linear` | reads and writes Linear | `network` |
| `notion` | reads and writes Notion | `network` |
| `slack` | posts to Slack | `network` |

### Databases and storage

| Tool | What it does | Needs |
| --- | --- | --- |
| `postgres` | the old name of `sql` with `kind: postgres`. It goes on working | `network` |
| `s3` | lists, gets and puts objects in S3 | `network` |
| `sql` | runs SQL on a database | `fs-write`, `fs-read`, `network` |
| `surrealdb` | queries SurrealDB | `network` |

### Pictures, sound and documents

| Tool | What it does | Needs |
| --- | --- | --- |
| `comfyui` | makes a picture with ComfyUI | `network` |
| `exiftool` | reads and writes metadata of media files | `shell` |
| `ffmpeg` | converts video and audio | `shell` |
| `html_extract` | picks parts out of HTML |  |
| `imagemagick` | edits pictures, and makes one of a PDF's page | `shell` |
| `mediainfo` | describes a media file | `shell` |
| `ocr` | reads the text in a picture | `shell` |
| `pandoc` | converts documents | `shell` |
| `pdf_extract` | reads the text of a PDF | `fs-read` |
| `pdf_render` | makes a PDF of HTML | `shell` |
| `xml` | reads and queries XML |  |

### Meaning and decisions

| Tool | What it does | Needs |
| --- | --- | --- |
| `embed` | turns text into vectors | `network` |
| `rerank` | orders texts by how well they answer | `network` |
| `systemone` | makes a typed decision about a piece of state | `network` |
| `vector_search` | searches by meaning | `python_eval`, `fs-write`, `network` |

### This computer and the network

| Tool | What it does | Needs |
| --- | --- | --- |
| `dns` | looks up a name | `network` |
| `env_vars` | reads environment variables | `env` |
| `gpg` | encrypts, decrypts, signs and verifies | `shell` |
| `ping` | checks whether a host answers | `shell`, `network` |
| `port_check` | checks whether a port is open | `network` |
| `process_list` | lists the running processes |  |
| `system_info` | describes the machine |  |
| `traceroute` | shows the way to a host | `shell`, `network` |
| `whois` | looks up who owns a domain | `network` |

## Adapters

An adapter carries one call out of the process:

```python
class Adapter(Protocol):
    name: str

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult: ...

    def check(self) -> CheckResult: ...  # before the run
```

`GenerateResult` is `text`, `raw` (the provider's response, verbatim), and optional `tokens_sent` / `tokens_received`. That is the whole contract.

An orchestration written for one runs on another with no edits, because the document never named the adapter — [Configuration](11-configuration.md) did. Adapters declare an optional `list_models()` (what `cof list --models <adapter>` calls) and are registered in `ADAPTER_REGISTRY`; [Adapter Conformance](../adapter-conformance.md) is the checklist for writing one, and the `adapter=` parameter of [`run_orchestration`](19-embedding.md#a-model-of-your-own) is how to use one without registering it.

The last column is the model that is asked for [when nobody chooses one](11-configuration.md#when-nobody-chooses); where the cell is empty, it is `llama3.1:8b`.

### On your computer

| Adapter | Model from | Default |
| --- | --- | --- |
| `llamacpp` | llama.cpp's server |  |
| `lmstudio` | LM Studio |  |
| `ollama` | Ollama |  |
| `tgi` | Text Generation Inference |  |
| `vllm` | vLLM |  |

### At a provider

| Adapter | Model from | Default |
| --- | --- | --- |
| `ai21` | AI21 | `jamba-large` |
| `anthropic` | Anthropic | `claude-sonnet-5-6` |
| `azure-openai` | Azure OpenAI |  |
| `cloudflare-workers-ai` | Cloudflare Workers AI | `@cf/meta/llama-3.3-70b-instruct-fp8-fast` |
| `cohere` | Cohere | `command-a-03-2025` |
| `databricks` | Databricks | `databricks-gpt-oss-120b` |
| `deepseek` | DeepSeek | `deepseek-flash` |
| `fireworks` | Fireworks AI | `accounts/fireworks/models/glm-5p3-flash` |
| `gemini` | Google Gemini | `gemini-3.5-flash-lite` |
| `groq` | Groq | `openai/gpt-oss-120b` |
| `huggingface-inference` | Hugging Face Inference | `meta-llama/Llama-3.3-70B-Instruct` |
| `mistral` | Mistral | `mistral-large-latest` |
| `nvidia-nim` | NVIDIA NIM | `qwen/qwen4-35b-a3b` |
| `openai` | OpenAI | `gpt-6-luna` |
| `perplexity` | Perplexity | `perplexity/sonar` |
| `qwen-dashscope` | Qwen, on Alibaba's DashScope | `qwen3.7-plus` |
| `replicate` | Replicate | `meta/meta-llama-3-70b-instruct` |
| `together` | Together AI | `zai-org/GLM-5.3-Flash` |
| `watsonx` | IBM watsonx | `meta-llama/llama-3-3-70b-instruct` |
| `xai` | xAI | `grok-4.3` |

### Through somebody else

| Adapter | Model from | Default |
| --- | --- | --- |
| `cyberdiner` | a CyberDiner network, which picks who answers | its own choice |
| `litellm` | LiteLLM | `openai/gpt-6-luna` |
| `openrouter` | OpenRouter | `~openai/gpt-luna-latest` |

### Through a program you are logged in to

| Adapter | Model from | Default |
| --- | --- | --- |
| `claude_code` | Claude Code | its own choice |
| `host_claude` | the Claude session that runs the document over MCP | its own choice |
| `pi` | pi | its own choice |

### For tests

| Adapter | Model from | Default |
| --- | --- | --- |
| `scripted` | no model: the answers are in a file |  |

## Runtime plugins

These are called **recorders** now. A recorder writes down what every run does, or sends it somewhere. The configuration names the ones that you want, each by its kind, with its settings beside it:

```json
{"runtime": {"record_to": ["jsonl", {"kind": "sqlite", "path": "runs.db"}]}}
```

[Recorders](../recorders.md) has the settings of each kind, and `cof info recorder:<kind>` prints them. A recorder changes nothing in a run, and one that fails doesn't stop it: what went wrong is in the state, under `runtime.plugins.events`.

### Files

| Recorder | What it does |
| --- | --- |
| `jsonl` | Adds a line of JSON to a file for everything that happens in a run. |
| `sqlite` | Writes each run, and each of its steps, into the tables of an SQLite file. |
| `duckdb` | Writes each run, and each of its steps, into the tables of a DuckDB file. |

### Databases

| Recorder | What it does |
| --- | --- |
| `postgres` | Writes each run, and each of its steps, into the tables of a Postgres database. |
| `cockroachdb` | Writes each run, and each of its steps, into the tables of a CockroachDB database. |
| `mysql` | Writes each run, and each of its steps, into the tables of a MySQL or MariaDB database. |
| `mssql` | Writes each run, and each of its steps, into the tables of a SQL Server database. |
| `clickhouse` | Writes each run, and each of its steps, into the tables of a ClickHouse database. |
| `surrealdb` | Writes each run, and each of its steps, into the tables of a SurrealDB database. |

### Documents and keys

| Recorder | What it does |
| --- | --- |
| `mongodb` | Keeps the state of each run as a document in a MongoDB collection. |
| `couchdb` | Keeps the state of each run as a document in a CouchDB database. |
| `firestore` | Keeps the state of each run as a document in Google Firestore. |
| `elasticsearch` | Keeps the state of each run as a document in an Elasticsearch index. |
| `opensearch` | Keeps the state of each run as a document in an OpenSearch index. |
| `redis` | Keeps the state of each run as JSON in Redis, under the key `run:<run id>`. |
| `memcached` | Keeps the state of each run as JSON in Memcached, under the key `run:<run id>`. |
| `dynamodb` | Keeps the state of each run as an item in a DynamoDB table. |

### Buckets

| Recorder | What it does |
| --- | --- |
| `s3` | Writes the state of each run into a file of its own in an S3 bucket. |
| `gcs` | Writes the state of each run into a file of its own in a bucket of Google Cloud Storage. |
| `azure_blob` | Writes the state of each run into a file of its own in a container of Azure Blob Storage. |
| `r2` | Writes the state of each run into a file of its own in a bucket of Cloudflare R2. |

### Messages

| Recorder | What it does |
| --- | --- |
| `kafka` | Sends a message to a Kafka topic for everything that happens in a run. |
| `rabbitmq` | Sends a message to RabbitMQ for everything that happens in a run. |
| `nats` | Sends a message to NATS for everything that happens in a run. |

### Logs, traces and numbers

| Recorder | What it does |
| --- | --- |
| `opentelemetry` | Sends a trace of each run, with a span for each step, to an OpenTelemetry collector. |
| `honeycomb` | Sends a trace of each run to Honeycomb. |
| `sentry` | Tells Sentry when a run fails, with the steps that came before. |
| `datadog` | Counts runs, steps and tokens in Datadog, through the agent on the same computer. |
| `prometheus` | Counts runs, steps and tokens for Prometheus. |
| `cloudwatch` | Writes a line to CloudWatch Logs for everything that happens in a run. |
| `loki` | Writes a line to Grafana Loki for everything that happens in a run. |

For a place that isn't here, you can [write a recorder of your own](../plugins.md), and name its module: `{"module": "my_package.recorder:Recorder"}`.
