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

## Keyboard shortcuts

Most movement keys work in lists, including the organization, project,
repository and PR selectors.

### General navigation

These movement keys work in selection lists and review panels. Text fields
and dialogs have their own controls, described below.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Move down/up |
| `gg` / `G`, `Home` / `End` | First/last item |
| `Ctrl-D` / `Ctrl-U` | Half page down/up |
| `PageDown` / `PageUp` | Full page down/up |
| `Esc` | Go back, cancel or close the current context |
| `q` | Quit from a selector or review; close many dialogs |
| `Ctrl-C` | Quit immediately |
| `?` | Open context-sensitive help; scroll with `j`/`k` or PageDown/PageUp, and close with `Esc`, `q` or `?` |

### Organization, project, repository and PR selection

| Key | Action |
| --- | --- |
| `Enter` | Open the selected item or PR |
| `Esc` | Return to the previous selector level |
| `R` | Reload the current level |
| `/` | Filter the current list by name, or PRs by title |
| `a` | Filter PRs by author |
| `r` | Filter PRs by reviewer |
| `s` | Cycle status: active, completed, abandoned, all |
| `c` | Clear the title, author and reviewer filters |
| `o` | Open the selected PR in a browser |

`/`, `a`, and `r` open a text field. `Enter` accepts it and keeps the filter;
`Esc` cancels the field. The filter value remains active until cleared.

### Files, Commits, Threads and Comments panels

| Key | Action |
| --- | --- |
| `1` | Focus Files |
| `2` | Focus Commits |
| `3` | Focus Threads |
| `4` | Focus the Comments panel |
| `0` | Return focus to Diff/Code |
| `h` / `l`, `←` / `→`, `Tab` / `Shift-Tab` | Move between side panels outside Diff/Code |
| `[` / `]` | Previous/next side panel when Files, Commits or Threads has focus |

In the Files panel:

| Key | Action |
| --- | --- |
| `Enter` | Fold/unfold a folder; otherwise open its file in the diff |
| `` ` `` | Switch between the folder tree and flat file list |
| `/` | Filter while typing; search matches the full path |
| `Enter` while filtering | Keep the filter and return to the file list |
| `Esc` while filtering | Clear the filter |
| `Ctrl-U` while filtering | Clear the filter text |
| `↑` / `↓` while filtering | Move through matching files |
| `f` | Open the selected file in the whole-file code view |

In the Commits panel, `Enter` scopes the review to the selected commit.
Selecting **Whole PR** returns to the whole-PR diff. In the Threads panel,
`Enter` reads a thread, `r` replies and `x` resolve/reactivates it.

### Diff

| Key | Action |
| --- | --- |
| `Enter` / `f` | Read a thread at the current line or open the file; `f` always opens the file |
| `J` / `K` | Next/previous changed file |
| `[` / `]` | Previous/next change in the file |
| `s` | Toggle unified/side-by-side diff |
| `H` / `L` | Prefer the old/new side in side-by-side diff |
| `z` / `+` | Toggle full-screen diff |
| `Esc` | Leave full screen, return to the Files/Commits/Threads panel, or leave the review |
| `c` | Comment on the line under the cursor |
| `/` | Search within the current diff |
| `n` / `N` | Next/previous diff match |
| `t` | Show/hide inline comment markers |

`Tab` moves to the Comments panel when threads are available, or to the most
recent side panel. `Shift-Tab` returns to that side panel.

### Whole-file Code view

| Key | Action |
| --- | --- |
| `j` / `k` | Move between lines |
| `w` / `b` | Move to the next/previous symbol |
| `gd` | Go to definition |
| `gr` | Go to references |
| `[` / `]` | Previous/next change |
| `Ctrl-O` / `Ctrl-N` | Go back/forward in code navigation history |
| `D` | Show/hide removed lines |
| `/` | Search within the file |
| `n` / `N` | Next/previous file match |
| `J` / `K` | Next/previous changed file |
| `c` | Comment on the current line |
| `r` / `x` / `Enter` | Reply/resolve/reactivate/read threads at the current line |
| `f` / `Esc` | Close the code view; `Esc` can also step back through navigation history |
| `e` | Open the current file in Neovim or `$VISUAL` / `$EDITOR` |

### Comments, metadata and review actions

| Key | Action |
| --- | --- |
| `C` | Write a general PR comment |
| `v` | Open the vote menu |
| `i` | Show PR metadata, description, reviewers and checks; `j/k` scroll |
| `R` | Refresh the open PR |
| `o` | Open the PR in a browser |
| `S` | Search PR content: title, description, threads and changed-file content |
| `F` | Search the whole repository at the reviewed revision |

In the Comments panel, `j/k` scroll the conversation, `[`/`]` or `n/N` switch
threads, `Enter` reads the thread, and `r`/`x` reply/resolve it. In an open
thread dialog, `j/k` scroll, `n/p` or `Tab/Shift-Tab` switch threads, and
`r`/`x` reply/resolve/reactivate.

### Text fields and confirmations

In a comment or reply field:

| Key | Action |
| --- | --- |
| `Enter` | Insert a newline |
| `Ctrl-S` / `Alt-Enter` | Submit; you will be asked to confirm |
| `Esc` | Cancel |
| `Ctrl-A` / `Ctrl-E` | Start/end of the current line |
| `Ctrl-U` | Clear before the cursor |
| `←` / `→`, `↑` / `↓`, `Home` / `End`, `Backspace` / `Delete` | Edit and move within the text |

Single-line fields accept `Enter` or `Alt-Enter` and cancel with `Esc`. Search
result lists use `j/k` or `↑/↓` to move, `Enter` to open a result, and `Esc` or
`q` to close. Confirmation prompts accept `y`/`Enter` to confirm and `n`/`Esc`/`q`
to cancel.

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
