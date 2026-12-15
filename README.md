# lgtm

A terminal UI for triaging and reviewing GitHub pull requests. One binary, a local SQLite cache, and your terminal's own colors.

## Install

Download a binary for macOS or Linux from [Releases](https://github.com/h0rv/lgtm/releases), or:

```sh
nix run github:h0rv/lgtm
cargo install --git https://github.com/h0rv/lgtm
```

The token comes from `$GH_TOKEN`, then `$GITHUB_TOKEN`, then `gh auth token`. `lgtm --print` syncs once and prints the inbox as TSV.

## Keys

| Key | Action |
| --- | --- |
| `j` `k` `↑` `↓`, `g` `G`, `^d` `^u` | move |
| `h` `l` `←` `→` | step out or in: child → parent → section header; `l` on a PR with no children opens details |
| `[` `]` | previous or next section |
| `-` `=` | collapse or expand every section |
| `1`–`9`, `Tab` `S-Tab` | switch tab |
| `Enter` | open the PR page (on a header: fold) |
| `o` | open on GitHub |
| `Space` | select (on a header: fold) |
| `a` | select everything shown |
| `A` | approve the selection, or the PR under the cursor, after a confirmation; approved PRs leave the list |
| `M` | merge the PR under the cursor after a confirmation, or add it to the merge queue |
| `p` | show or hide the preview; `{` `}` or the mouse wheel scroll it |
| `/` | filter by owner, repo, title, author or branch; `Esc` clears |
| `z` | switch between compact rows and comfy cards |
| `r` | refresh |
| `?` | help |

Badges: `ci ✓` checks pass, `ci ✗3` three fail, `ci ◌2` two running; `rv ✓` approved, `rv ✗` changes requested, `rv ◌` waiting for review; `merge ✗` conflicts with base; `draft`. `?` shows the same legend.

The mouse also works. Click a tab, a row, a section header or a stack chevron. Click the left column to select a row. Scroll to move.

On a wide terminal the right half previews the PR under the cursor.

### The PR page

`Enter` opens a page with three views: Overview, Files and Checks. `Tab`, `1`, `2` and `3` switch between them.

- **Overview** shows the status, the description, open review threads and the conversation.
- **Checks** lists every check, failures first. `Enter` or `o` opens the selected check.
- **Files** shows every changed file in one scroll, with the file list on the left. Review threads appear under their line. Resolved threads shrink to one line, and outdated ones sit at the top of their file. `◆2` in the file list means two unresolved threads, `✓` viewed, `•` changed since you viewed it.

| Key | Action |
| --- | --- |
| `j` `k` `^d` `^u` `Space` `g` `G` | scroll; on Files, move the line cursor |
| `[` `]` | previous, next file |
| `m` | mark the file viewed on GitHub, fold it and go to the next one; again to undo |
| `Enter` on a file header | fold or unfold the file |
| `d` | switch the diff engine: native, delta, difft |
| `s` | switch between a split (side by side) and an inline diff |
| `e` | on Overview, expand or fold long comments |
| `L` | set the language for this file; empty resets |
| `J` `K` | previous, next PR |
| `r` | reload this PR |
| `o` | open on GitHub (the selected check on Checks, the files tab on Files) |
| `Esc` `h` `q` `←` | back to the list (`Esc` first clears a selection) |

The native engine highlights GitHub's patch with bundled syntaxes and the 16 terminal colors. delta reads the same patch and uses your delta config. difft compares whole files: it reads them from a local clone when you map one under `[clones]`, and otherwise fetches the file at the merge base and at the head, two REST requests per file. File contents are cached by commit, so a file is fetched once.

Images in the description are drawn in place. lgtm asks the terminal once, after the first frame, whether it speaks the Kitty, iTerm2 or Sixel graphics protocol, and falls back to colored blocks. Images come from the signed links in GitHub's rendered HTML, so your token is never sent to an image host.

### Reviewing

On Files, a cursor walks the diff. Review threads, your drafts and code lines are all places it can stop.

| Key | Action |
| --- | --- |
| `v` `V` | start or end a selection; dragging the mouse also selects |
| `c` or `Enter` | comment on the selected lines, or edit the draft under the cursor |
| `n` | add a note: like a comment, but it stays local and only goes into exports |
| `x` | delete the draft under the cursor |
| `S` | submit the review: `a` approve, `r` request changes, `c` comment, then an optional summary |
| `R` | reply to the thread under the cursor (posts at once) |
| `T` | resolve or reopen the thread under the cursor |
| `X` | export notes as Markdown and JSON |

Comments, replies and summaries open in an editor box with Vim keys (`vim = false` for plain keys). `Ctrl-S` saves, and so does `Enter` in normal mode. `Ctrl-G` inserts the selected lines as a GitHub suggestion. `Ctrl-E` opens the text in `$VISUAL` or `$EDITOR`. `Esc` leaves insert mode, then cancels. Comments can span several lines, including both sides of a change. Commenting switches to the native diff, because it knows the line numbers.

Drafts are saved in the cache and survive restarts. Submitting posts every pending comment as one review against the commit you commented on, then keeps your notes. lgtm refuses an approval or a change request on your own PR before asking GitHub.

`X` writes `~/.cache/lgtm/notes/<owner>-<repo>-<n>.md` and `.json`. They hold the PR's link and head commit, each draft comment and note with its file, lines and code, and the open review threads, ready to hand to an agent.

## Config

The config lives at `~/.config/lgtm/config.toml`, or under `$XDG_CONFIG_HOME`. Every key is optional.

```toml
density = "compact"     # or "comfy" (default); `z` switches at runtime
key_hints = true        # key hints on the left of the bottom line
vim = true              # Vim keys in the comment editor
images = "auto"         # or "blocks" or "off"
default_tab = "acme"    # tab to open on; any tab label, case ignored

# Tabs: All, then your own tabs, then one tab per repo owner.
owner_tabs = true       # set false to hide the automatic owner tabs
owner_tab_min = 2       # owners with fewer PRs go into an "Other" tab
orgs = ["acme"]         # shorthand for a tab matching acme/*

# Section order. Leave a section out to hide it.
sections = ["needs_review", "team_review", "attention", "ready", "waiting", "drafts"]
collapsed = ["drafts"]

[[tabs]]
name = "infra"
repos = ["acme/*terraform*", "acme/devops-*"]   # owner/name, * is a wildcard

[[tabs]]
name = "oss"
repos = ["*/*"]
exclude = ["acme/*", "me/*"]

[refresh]
interval_secs = 300   # background refresh; at least 60

[github]
api_url = "https://api.github.com"   # or https://ghe.example.com/api/v3

[diff]
engine = "native"     # or "delta" or "difft"; `d` switches at runtime
split = false         # side by side; `s` switches at runtime

[diff.languages]      # force a language by path glob
"*.tpl" = "go"
"charts/**/*.yaml" = "yaml"

[clones]              # local clones difft reads with `git show`
"acme/web" = "~/code/web"
```

## Rate limits

lgtm draws from the cache on the first frame. It syncs at startup only when the cache is older than two minutes. Other syncs happen on `r` (at most once every 10 seconds) or on the background interval. Background refresh pauses after the terminal has been unfocused for a minute.

One sync is two GraphQL searches run side by side, your PRs and the ones awaiting your review, together about 6 points of the 5000 per hour. Opening a PR costs one more point for its description, comments and checks, plus one REST request for its files. Both are cached and shown at once on the next visit. A description is fetched again only when the PR gets new commits, or when it is older than two minutes and the list shows an edit or running checks. The preview shows every PR's last saved description at once. It also fetches the two PRs above and below the cursor ahead of time, one at a time, and only when there is no saved copy for their latest commit. When less than 10% of the budget is left, syncs happen four times less often. Below 100 points left, lgtm waits for the reset. Failures back off exponentially, up to 15 minutes.

## Development

```sh
devenv shell                     # Rust, clippy, rustfmt, cargo-deny
check                            # fmt, clippy, test, deny, doc
shot .shots/page.png j :Enter    # screenshot after pressing j, Enter
```

`shot` runs lgtm in a detached tmux session (`SHOT_SIZE`, default `140x40`) and renders a PNG with headless Chrome. `:Name` is a tmux key name.

Pushing a `v*` tag builds release binaries.
