# Azure DevOps PR Review TUI

## Goal

A keyboard-first, lazygit-inspired terminal app for reviewing Azure DevOps pull requests without switching to a browser.

## Core workflow

1. Select an organization, project, repository, and PR; filter by author, reviewer, status, or title.
2. Browse changed files and commits; view the full PR diff or a selected commit.
3. Switch between unified and side-by-side diffs, navigate changes, and search within the review.
4. Read and reply to inline threads, add line comments, resolve threads, and cast a review vote.
5. Refresh the PR and open it in a browser when needed.

## Interface

- Lazygit-style panels with a visible focus indicator, contextual shortcuts, and `?` help.
- Vim navigation: `j`/`k` to move, `h`/`l` to change focus, `/` to search, `Enter` to open, and `Esc` to go back. Inherit keymaps from Lazygit when in doubt.
- Display PR metadata, reviewers, checks, current diff scope, and loading/error states.
- Preserve navigation context when switching panels or diff modes; make side-by-side mode responsive to terminal width.

## Code navigation

- Search changed files and PR content; navigate between matches.
- Jump to definition using an available language server and a local checkout at the reviewed revision. Show a clear message when no compatible server or checkout is available.
- Open files in `$EDITOR`; never silently switch branches or modify the user's working tree.

## Access and correctness

- Target Azure DevOps Services and Azure Repos Git first. Support Azure CLI sign-in and follow organization authentication policies.
- Fetch PR data through Azure DevOps APIs; use a local clone when needed for code navigation. Reading diffs should not require a clone.
- Clearly identify the reviewed PR revision and diff base; refresh stale data before a vote and warn if the PR changed during review.
- Require confirmation for votes and other consequential actions. Keep credentials out of logs.
- Use $AZURE_DEVOPS_PAT or $AZURE_DEVOPS_EXT_PAT environment variables for authentication, and support Azure CLI sign-in.

## Later / open for review

- Draft comments and batch submission, file-reviewed markers, iteration comparison, notifications, and multi-repository queues.
- Azure DevOps Server, configurable keybindings and themes, and additional Git providers.
- Decide language and TUI framework after the workflow is agreed.

## Feasibility

The PR list, metadata, comments, votes, and basic diffs are straightforward API/TUI work. A polished side-by-side diff and accurate inline comment positioning require more care. Jump-to-definition is the largest dependency: it requires local source at the right revision plus a configured language server and may need an isolated worktree.
