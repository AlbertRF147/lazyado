# lazyado

A keyboard-first Azure DevOps Services / Azure Repos Git pull-request reviewer,
built with Rust and ratatui. Reading reviews and diffs does not require a clone.

## Install and sign in

With a Rust toolchain supporting edition 2024:

```text
cargo install --path . --locked
```

Set `AZURE_DEVOPS_PAT` or `AZURE_DEVOPS_EXT_PAT` in your environment using your
secret manager (the first nonempty value wins), or install Azure CLI and run
`az login`. Azure CLI access tokens are refreshed automatically. Use a PAT
with Code read/write permissions for comments and votes; organization policies
and your account permissions still apply. Tokens are not written to app config.

## Usage

```text
lazyado
lazyado --org contoso --project Platform --repo web-app --pr 1201
lazyado --org contoso --project Platform --repo web-app --repo-path /path/to/clone
lazyado --demo
```

The app can infer the repository from an Azure Repos remote in the current
checkout. Otherwise select organization, project, repository and PR.
If organization discovery fails or returns no organizations, enter its name.
Use `--demo` for offline sample data; it makes no Azure calls.

## Keys

| Keys | Action |
| --- | --- |
| `j/k`, arrows, `gg/G`, Ctrl-D/U | Move, first/last item, half page |
| `h/l`, ←/→, Tab/Shift-Tab | Previous/next side panel (Files, Commits, Threads), as in lazygit |
| `1`/`2`/`3`, `0`, `4` | Focus Files/Commits/Threads, diff or code, Comments |
| Enter, Esc, `q`, `?` | Open/select, back/cancel, quit, help |
| Enter on a folder, `` ` `` | Fold/unfold, switch between tree and flat file list |
| `f` | Open the whole file (code view); close it again |
| `/` in Files | Filter the list while typing; Enter keeps the filter, Esc clears it |
| `z` or `+` | Full screen for the diff or code view; `z` or Esc leaves |
| `J`/`K` in diff or code | Next/previous file in the list (shows its diff) |
| `/`, `n/N` | Search current diff or file; next/previous match |
| `F` | Search the whole repository at the reviewed revision (local clone) |
| `S` | Search PR title, description, threads and old/new changed-file content |
| `a`, `r`, `s`, `c` in PR list | Filter author/reviewer, cycle status, clear filters |
| `s`, `[`/`]`, `H/L` in diff | Toggle diff mode, previous/next change, select old/new side |
| `gd`, `gr` | Definition, references (diff or code view) |
| `w`/`b`, Ctrl-O/Ctrl-N, `D` in code view | Next/previous symbol, history back/forward, show/hide removed lines |
| `t` | Show/hide inline comments |
| `i` | Full metadata, description, reviewers and checks; `j/k` scroll |
| `c` in diff or code, `C` | Line comment, general PR comment |
| Enter, `r`, `x` on threads | Read, reply, resolve/reactivate |
| Ctrl-S or Alt-Enter in comment | Submit for confirmation; Enter inserts a newline |
| `v`, `R`, `o` | Vote, refresh, open PR in browser |
| `e` | Open the selected file in Neovim in a side pane (Herdr/tmux), else `$VISUAL` / `$EDITOR` |

Select **Whole PR** or a commit in the Commits panel. Side-by-side mode falls
back to unified in narrow terminals. A two-line header shows author, branches,
votes and check summary (`i` has the details). Files are a folder tree sorted
folders-first with single-child folders merged; the full path of the selected file
is shown under the list. The Comments panel below the diff shows the full
conversation of the threads at the cursor (or the thread selected in Threads) and
is hidden when there are none; threads also appear inline under their diff line.
The code view shows the whole file at the reviewed revision, with `+` added,
`~` modified, `-` removed and `●` commented lines marked.
Syntax colors come from `highlight` and are computed off the UI thread, so the
diff appears first and gets colored a moment later. Votes, comments, thread status
changes, and external navigation require confirmation. PR revisions are checked
before votes and inline comments; stale reviews are blocked and refreshed.

The Files filter matches the full path: space-separated words must all match
(case-insensitive unless the word has a capital), and extensions such as `.cs` or
`*.ts *.tsx` match any one of the listed suffixes.

The open PR is polled every 30 seconds (`--poll <seconds>`, `0` turns it off) for
status, reviewers, threads and checks. Polls, and your own comments, replies,
thread changes and votes, update in place without moving your selection. A new
push is only announced (`NEW PUSH`), so lines do not shift under you; press `R`
to load it.

## Code navigation

`gd` and `gr` need no language server, project restore or build. `gd` uses a
symbol index (tree-sitter) built from the reviewed commit's Git objects, for C#,
TypeScript/TSX/JavaScript, Python and CSS/SCSS. It considers variables in scope,
declared receiver types, the enclosing type and relative imports. It jumps when
one candidate is clearly best and otherwise lists them. Standing on a declaration
lists the other ones, e.g. the implementations of an interface method. `gr` lists
whole-word matches. In other languages `gd` also falls back to that text search.

It reads syntax, not compiled code: overloads and complex generics may give a
list, and symbols declared in libraries are not found. Press `e` for full IDE
features: Neovim opens at the current line with your own configuration and
language servers, and later `e` presses reuse that instance.

With a local clone the whole repository is indexed; without one, only the PR's
changed files.

## Limits and safety

- Services/Git only: no Azure DevOps Server, batch drafts, iteration comparison,
  notifications, or multi-repository queue.
- Text files are limited to 16 MiB per version; binary files have no text diff.
  PR-wide content search returns at most 1,000 matches and may require many API calls.
- Repository navigation, `F` and `e` require a matching local clone with the
  reviewed commit already present (`git fetch` if it is missing). The app never
  fetches, switches branches, checks out files, runs checkout hooks/filters, or
  edits the original worktree. `gd`, `gr` and `F` only read Git objects.
- `e` exports plain Git blobs to a private snapshot in the user cache
  (`lazyado/worktrees`), one per commit, keeping the three newest; symlinks and
  submodules are excluded. It asks for confirmation every time, because editors
  and language servers may execute project configuration or code. Cancel for
  untrusted PRs. PAT environment variables are removed from the editor process.
- Revision checks and writes are separate Azure API calls, not an atomic
  compare-and-set. A PR can still change during submission. Refresh and verify
  the reviewed revision when changes are arriving concurrently.

Development checks: `cargo test --all-targets` and `cargo clippy --all-targets -- -D warnings`.
