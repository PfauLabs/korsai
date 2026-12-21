# Benchmarks and corpus validation

This page describes how korsai's corpus numbers are produced and how they should be read.
The harness is `scripts/corpus/corpus.py`. It needs only Python 3.9+, git, and a korsai binary.

## What was wrong with the 0.1.0 numbers

The README for 0.1.0 published a gold-vs-slop table. Its numbers are withdrawn until they
are re-measured with the method below, for these reasons:

- **Counts were presented as precision.** "0 false positives" for `blocking-in-async`,
  `single-impl-trait` and `unwired-code` on the reference libraries was never measured by
  labeling findings. For publishable libraries, `unwired-code` and `single-impl-trait`
  exempt every reachable public item by construction, so a library with zero findings
  shows that the exemption works, not that the rule is precise. Precision has to come
  from labeled findings, and it has to include code the rules can actually see:
  applications, `publish = false` crates, async code.
- **The separation ratio was not normalized.** "47.4×" divided raw finding counts. It
  did not account for repository size, and the slop repositories' sizes were not
  recorded. A larger codebase produces more findings at the same quality.
- **The table and the text disagreed.** The table listed 10 `unwired-code` findings for
  the reference set. The per-repo text added up to 6.
- **Nothing was pinned.** The commits that were measured were not recorded, and neither
  was the korsai version. The numbers could not be reproduced.

## Corpus

`scripts/corpus/manifest.csv` lists every repository with its URL, the tag (or `HEAD`)
it was pinned from, and the exact commit. `corpus.py pin` re-resolves refs to commits;
review the diff it produces like any other change.

- **Gold** is mature, human-maintained Rust. It includes libraries (`anyhow`, `bytes`,
  `serde_json`, `bstr`, `jiff`, `jrsonnet`) and applications: `fd` and `ripgrep`, plus
  large async workspaces with unpublished crates (`uv`, `nushell`, `helix`, `atuin`,
  `lemmy`, `vector`). The applications matter most because closed-world rules
  (`unwired-code`, `single-impl-trait`) are silent on public library APIs by design.
  For every repository the harness records how many workspace packages are
  `publish = false`.
- **Slop** is the five AI-generated repositories named in the README. They have no
  release tags, so they are pinned at the `HEAD` commit of 2026-12-13. The commits behind
  the 0.1.0 numbers were not recorded.
- Gold does not mean defect-free. A gold finding can be a true positive. Only labels
  decide that.

The `subset` column marks the small, quick rows that the nightly workflow runs.

## Measuring

```bash
cargo build --release --locked --bins
python3 scripts/corpus/corpus.py run --korsai target/release/korsai            # every row (slow: hours, network)
python3 scripts/corpus/corpus.py run --korsai target/release/korsai --subset nightly
python3 scripts/corpus/corpus.py run --korsai target/release/korsai --only fd,ripgrep
```

For each selected row, the harness does the following:

1. It shallow-fetches exactly the pinned commit into `~/.cache/korsai-corpus/repos/<name>`
   (override with `--cache` or `KORSAI_CORPUS_CACHE`). Later runs reuse the checkout and
   korsai's incremental `target/korsai` cache.
2. It counts Rust KLOC. With `tokei` installed, it uses tokei's Rust code lines. Without
   it, it counts non-blank lines that are not `//` comments in every `*.rs` outside
   `target/` and `.git/`. The method is recorded per row, so do not mix methods in one
   comparison. Tests, benches and examples are included because korsai analyzes all
   targets.
3. It runs `korsai check <workspace> --format json --profile all` when the binary
   supports those flags, and `korsai check <workspace> --json` otherwise (0.1.0). It
   records the exit status and the wall time.
4. It runs `cargo metadata --no-deps` to count workspace packages and how many of them
   are `publish = false`.

It writes these files to `--out` (default `target/corpus/`):

| File | Contents |
|---|---|
| `results.csv` | One row per repo: commit, status, seconds, KLOC, packages, per-rule counts |
| `summary.md` | The same as a table, plus per-corpus totals with findings per KLOC |
| `findings.csv` | Every finding, in the labeling layout below, label columns empty |
| `raw/<name>.json`, `raw/<name>.stderr` | korsai's output, verbatim |

Per-KLOC rates make the two corpora comparable in size. They are still rates of
findings, not of defects, so do not quote a slop/gold ratio without the precision of
the rules involved.

### Local trees

`--local NAME=PATH` measures a directory you already have instead of cloning. The tree is
copied into the cache first, so korsai's `target/` never lands in your copy. With
`--local-only`, only those trees are measured. A name that is not in the manifest gets
the `gold` corpus unless it is prefixed with `slop:`. The reviewer's dependency-stripped
crates.io copies are measured offline like this:

```bash
python3 scripts/corpus/corpus.py run --korsai target/release/korsai --offline --local-only \
  --local bstr=real/bstr-1.14.0 --local serde_json=real/serde_json-1.0.157 \
  --local jiff=real/jiff-1.1.1 --local gold:regex-automata=real/regex-automata-0.4.19 \
  --local gold:clap_builder=real/clap_builder-4.6.10
```

## Labeling

`findings.csv` is the labeling sheet. `scripts/corpus/labels-template.csv` has the same
header:

| Column | Meaning |
|---|---|
| `fingerprint` | First 16 hex digits of sha256 over repo, rule, diagnostic key (or message) and file. It stays stable when lines shift, so labels survive re-runs at the same commit. |
| `repo`, `corpus`, `rule`, `location`, `key`, `message` | Copied from the finding (`location` is `file:line`) |
| `label` | `TP`, `FP` or `unsure` |
| `annotator` | Who labeled the row |
| `note` | Why, in a sentence; required for `FP` and `unsure` |

Each annotator copies the sheet, fills in `label`, `annotator` and `note`, and keeps the
file, for example in `scripts/corpus/labels/<korsai-version>-<annotator>.csv`. Guidelines:

- **TP** means a maintainer would accept a change that addresses the finding. That
  includes adding an explicit `#[allow(..., reason = "...")]` where the rule asks for
  one. **FP** means the finding is wrong about the code, or it is right but not worth
  changing in that codebase. **unsure** is for the rest. Do not guess.
- Label each finding without looking at what others labeled. At least two annotators
  should label a sample of every rule.
- **Sampling.** When a rule has more findings than you can label, sort the sheet by
  `fingerprint` and label the first N rows of that rule. Fingerprints are hashes, so this
  gives a uniform, reproducible sample with no seed to agree on. Report N.

## Precision

```bash
python3 scripts/corpus/corpus.py precision labels/*.csv --findings target/corpus/findings.csv [--corpus gold]
```

For each rule, this prints TP, FP, unsure, precision = TP / (TP + FP) and its 95% Wilson
score interval. With `--findings`, it also prints the share of findings that were
labeled. When several annotators labeled a finding, the majority of their TP/FP votes
decides; a tie counts as unsure. The output also reports inter-annotator agreement.

The Wilson interval is used because it stays meaningful at the small counts and extreme
proportions that per-rule labels produce: with 0 FP out of 24 labeled findings, it gives
precision in [0.862, 1.000], not a bare 100%. Unsure labels are left out of the estimate
and reported next to it. If there are many of them, the estimate is weak however narrow
the interval is.

## Nightly

`.github/workflows/corpus.yml` runs the harness on the `nightly` subset every night. It
can also be dispatched by hand for any subset or list of names. It uploads `corpus-out/`
as an artifact and appends the summary to the job page. It never commits anything.
Numbers in the README come from a recorded run: name the korsai version and the
manifest commit next to them.

## Testing the installer

The installer is tested with the same kind of harness. `.github/scripts/test-install.sh`
starts `fake-release-server.py`, a local stand-in for GitHub Releases that includes the
`/releases/latest` redirect, and points `KORSAI_RELEASES_URL` at it. It then checks a
fresh install, an upgrade, the refusal to replace a foreign directory, the missing-asset
and no-downloader errors, and the wget fallback (when wget is installed). Pass a real
bundle to also run `korsai check` from the installed copy:

```bash
scripts/package-bundle.sh dist
.github/scripts/test-install.sh dist/korsai-<version>-<target>.tar.gz
```
