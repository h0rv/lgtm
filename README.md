# lgtm

A terminal to-do list for GitHub pull requests.

lgtm sorts the open PRs that involve you into what needs your review, what needs your attention, and what is ready to merge. Open one to read it, review the diff, comment, approve or merge, without leaving the keyboard. When you approve or merge a PR, it leaves the list.

![lgtm](docs/demo.gif)

## Install

```sh
brew install h0rv/tap/lgtm
```

Or download the binary for your Mac or Linux machine into `~/.local/bin`:

```sh
curl -fsSL https://raw.githubusercontent.com/h0rv/lgtm/main/install.sh | sh
```

The binaries are also on the [Releases](https://github.com/h0rv/lgtm/releases) page. With Nix or Cargo: `nix run github:h0rv/lgtm` or `cargo install --git https://github.com/h0rv/lgtm`.

lgtm reads a token from `$GH_TOKEN`, then `$GITHUB_TOKEN`, then `gh auth token`.

## Use

```sh
lgtm            # open the list
lgtm --demo     # try it on made-up PRs, no token needed
lgtm --print    # sync once and print the list as TSV
```

| Key | Action |
| --- | --- |
| `j` `k` | move |
| `Enter` | open the PR: Overview, Files and Checks |
| `A` | approve |
| `M` | merge, or join the merge queue |
| `o` | open on GitHub |
| `/` | filter |
| `?` | every key |
| `q` | back, or quit |

On Files, `v` selects lines, `c` comments, `m` marks a file viewed and `S` submits the review.

## Docs

- [Keys](docs/keys.md): every key, on the list, the PR page and in the comment editor.
- [Config](docs/config.md): tabs, sections, diff engines and the other settings.
- [API use](docs/api.md): what lgtm fetches, what it caches, and how it stays inside GitHub's rate limit.

## Development

```sh
nix develop                 # Rust, clippy, rustfmt, cargo-deny, vhs
cargo test
vhs docs/demo.tape          # rerecord the GIF and screenshots
```

Pushing a `v*` tag builds release binaries. Then `scripts/formula.sh vX.Y.Z` prints the Homebrew formula for [h0rv/homebrew-tap](https://github.com/h0rv/homebrew-tap).
