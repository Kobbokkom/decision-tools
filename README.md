<img src="assets/icon.png" width="96" height="96" alt="Decision Tools branching-path icon">

# Decision Tools

A self-hosted Rust MCP server for typed judgments and workflows built from registered scripts. Use it to triage a PR, check a release, or run a recurring procedure and retrieve its result later.

## Try it locally

Build with Rust 1.93+ using `cargo build --locked --release`. On Windows, run `target\release\decision-tools.exe local` for the local MCP tools or use `check-config` to validate a registry. The workflow modes below require macOS or Linux and Python 3 for the example scripts.

Register a stdio MCP server named `decision-tools` in your client. Use the absolute paths for your checkout and a state directory that already exists.

```json
{
  "command": "/path/to/decision-tools/target/release/decision-tools",
  "args": [
    "--config", "/path/to/decision-tools/examples/workflows.toml",
    "--db", "/path/to/state/runs.sqlite3",
    "--demo", "stdio"
  ]
}
```

Call `workflow_list`, then start either example.

| Workflow | Example input |
| --- | --- |
| `pr-triage` | `{"paths":["README.md"],"summary":"Clarify the sample"}` |
| `deployment-check` | `{"expected_version":"0.1.0","actual_version":"0.1.0","http_status":200}` |

The deployment example takes a captured HTTP response as a fixture. An operator can register a read-only probe against an approved service to collect live evidence. Demo answers are deterministic fixtures.

| MCP tool | Purpose |
| --- | --- |
| `decide` | Judge evidence with choice, yes/no, or score questions, or locate a target in an image with Box. |
| `workflow_list` | Discover the backend, workflow inputs, OpenRouter approval requirements, UTC schedules, and the latest scheduled run IDs. |
| `workflow_start` | Accept validated input and return a run ID. Set `allow_provider` only after approving evidence for a workflow that requires it. |
| `workflow_get` | Read one run's status, completed steps, and usage. |
| `workflow_cancel` | Cancel pending execution or signal a running step. Completed external effects may remain. |

## Local tools: grep and browse

`decision-tools local` serves `decide`, `grep` and `browse` on stdio for one machine. It needs no registry or database, so every client session can start its own copy. Run it where the source and the browser are, since the shared server cannot see your files or localhost.

| MCP tool | Purpose |
| --- | --- |
| `grep` | Find where a described behavior is implemented. The provider rates file previews, then line windows of the best files. Returns ranked paths, line ranges and excerpts. Key files, credential stores, lockfiles, hidden and ignored paths are never read. |
| `browse` | Check or operate a page in a private headless Chrome with a throwaway profile. Each step reads a numbered element table and asks for one operation and one target in a single request. Typing needs `allow_typing`. Set `DECISION_TOOLS_CHROME` when Chrome is not in a standard place. |

Both tools send data to OpenRouter only when the call sets `allow_provider`. Register the client command as `decision-tools local` with `OPENROUTER_API_KEY_FILE` set.

## Models and image decisions

For live decisions, give the process `OPENROUTER_API_KEY_FILE` or `OPENROUTER_API_KEY` and remove `--demo`. Copy [models.toml](models.toml), edit the model IDs and pass `--models-config /absolute/path/models.toml` before the subcommand, or set `DECISION_TOOLS_MODELS_CONFIG`. The bundled defaults are OpenRouter `~vendor/family-latest` names, which follow the newest version, so a retired version does not break the tools. They use `~liquid/d1-ultra-latest` for Choice, Noul and Score in `decide`, workflow decisions, `grep`, and `browse`. `local_decision` inherits `decision` from TOML unless you set it. `browser_text` controls the model that writes browser field values.

Existing overrides take precedence for their own role. `--model` or `DECISION_TOOLS_MODEL` overrides the general and workflow model. `--local-model` (also `--jev-model`) or `DECISION_TOOLS_JEV_MODEL` overrides `grep` and `browse`. `--text-model` or `DECISION_TOOLS_TEXT_MODEL` overrides browser field text.

For a Box question, pass one PNG or JPEG in `image` as a base64 data URL (up to 512 KiB decoded), and set `evidence` to text, JSON, or an empty string. Set `allow_provider` after approving both the evidence and image. The entire request uses `box_model`, which defaults to `~typesafe/jev-latest` for OpenRouter Box support. For Jev, resize each side to 256–1,568 pixels and keep at least 78,400 pixels in total. See the [OpenRouter image limits](https://openrouter.ai/docs/guides/community/multimodal-decisions#limits).

The answer includes `top`, `bottom`, `left`, and `right` as fractions measured from the top-left corner, plus `confidence` when the model provides it. Jev can return a box even for an absent target. Ask a companion `noul` question to check whether the target is present. Box is available through `decide`.

## Register your own scripts

Use [the example registry](examples/workflows.toml) as a starting point. Each executable gets operator-defined arguments and one JSON object on stdin, with `input` and previous step `results`. Exit successfully with one JSON value on stdout. The service validates input before accepting a run and bounds output to 64 KiB. `decision-tools --config workflows.toml check-config` validates the graph.

Use `source = "$input"` or the name of an earlier step. Map each decision outcome to the next registered step or `"$done"`. Choice outcomes use criterion keys, yes/no uses a 0.5 threshold, and score uses `min_score` with `at_or_above` and `below`. An optional schedule starts a workflow on UTC epoch multiples of `every_secs`. If the queue is full, the scheduled run records a failure.

For a shared service, follow the [Fedora deployment and MCP guide](docs/deploy.md). See [execution and evidence policy](docs/policy.md) before deploying a script or enabling external judgments.
