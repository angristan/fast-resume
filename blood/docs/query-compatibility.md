# Search compatibility with Rust

`fr-blood` uses Tallyho for every search. Its [query planner](../tally.blood)
follows the structure of [Rust fast-resume](../../src/index/queries.rs)
with Tantivy 0.26.1.

```sh
"$frb" -a codex --json 'title:refresh AND token'
"$frb" -a codex --no-refresh --list 'refresh NOT expired'
```

In local mode the first command refreshes only Codex. The second searches
the committed index for the configured Codex root. An inline `agent:codex`
alone would let the refresher scan every available agent. See
[refresh scope and deletion rules](refresh.md#what-a-tallyho-refresh-changes).

For `--list` and `--json`, `--agent` and `--directory` each replace the
corresponding inline filter. `--stats` applies just those two flags and
ignores the positional query. With only filters, results are newest first.

The [picker](../README.md#picker) starts with `-a` and refreshes all
available stores in the background. Selecting a tab or entering an agent
filter clears that initial choice. Removing the filter then shows all
agents. An inline directory filter temporarily overrides `-d`; removing
it restores `-d`.

## How filters combine

The last `agent:`, `dir:` or `date:` of each kind wins. Within a list,
any positive choice can match and any `!` choice vetoes a match. With
only exclusions, everything else passes. An agent name must match
exactly. A directory can match anywhere in the path. Both comparisons
use lowercase text. For example, `agent:claude,codex dir:api,!test`
includes `/repo/API` for either agent and excludes `/repo/api/tests`.
All active filters must pass, including the snapshot's source restrictions.

`date:<7d` and `date:week` include a session exactly seven days old.
`date:>1w` starts one nanosecond earlier and includes every older
session. `date:!week` has the same effect. Relative units are fixed
durations, with 30 days per month and 365 per year. `today` and
`yesterday` follow the local calendar. The app checks the UTC offset at
each distinct timestamp near the requested day, defaulting to UTC if
the clock cannot supply an offset. This covers a clock change that
crosses midnight twice.

On Linux, `TZ=UTC`, `UTC0` or `GMT0` with no `TZDIR` selects a fixed UTC
range. For dense days the CLI can read `/etc/localtime` or a zone file
selected by an absolute `TZ` path under `/etc/zoneinfo` or
`/usr/share/zoneinfo`. It checks the system clock at the boundaries and
the zone rules at each candidate timestamp. A disagreement, an offset
change or an unsupported configuration sends the query back through
the clock. This assumes trusted system zone files. A bare zone name such
as `Europe/Paris` uses the clock directly, as does the picker outside
the explicit UTC case.

Tallyho applies these restrictions before counting and ranking the
page. A directory list with more than 1,024 distinct choices uses a
scan of the directory column to collect matching IDs first. Splitting
the list into separate filters would require a match in every group.

## How a text query matches

After extracting filters, the app adds the scores of three alternatives.
A match in any one qualifies.

1. The parsed expression gets a 5× boost. It supports `title:` and `content:`,
   single- and double-quoted phrases, required and excluded terms, parentheses
   and decimal boosts. `AND` binds more tightly than `OR` or whitespace. Repetition adds
   score. A literal like `amber_plume` becomes a phrase. In `amb*`, the star
   is punctuation in this branch. A standalone `*` matches all sessions.
   `"amber pl"*` matches a phrase ending with a prefix.
2. Each whitespace-separated piece of at least three Unicode scalars becomes
   a lowercased `raw_fuzzy_prefix` clause. All clauses must match a title or
   content term within one prefix edit. Swapping adjacent scalars counts as
   one edit: `caéf` matches `café`, and `東駅京` matches `東京駅`.
   Signs and punctuation stay in the query. Deleting the dot in `am.ber` or
   replacing it in `am.er` matches `amber`. Two dots in `am..ber` cost too
   much. Likewise, `amber -plume` can match both words by deleting the minus.
   `amber NOT plume` also requires a fuzzy match for `NOT` in this branch.
3. A single piece of at least three characters can match a literal,
   case-insensitive directory substring, including slashes.

With `tantivy_norms`, BM25 groups nearby field lengths into the same scoring
bucket. In the `normprobe` fixture, replies with 96 and 97 filler words get
the same length penalty. The newer reply with 97 wins, as in Rust. Using
exact lengths put the shorter reply first. The newest reply, with 200 filler
words, ranks last in both modes.

The index is shared across agents. Restricting eligible IDs before pagination
keeps hidden sessions off the page. BM25 statistics still come from the
shared index. With `tantivy_stats`, replaced documents can also affect term
frequencies until their segments are merged. A rebuild reparses sources
in that index, so it can score differently from a fresh index. The update fixture replaces “Amber plume”
and “Amber lantern” with “Violet lantern” and “Amber violet”. The live titles now
contain `lantern` and `amber` once each. The older versions add two
occurrences of `amber` and one of `lantern`. For
`title:lantern OR title:amber^1.1`, “Violet lantern” ranks first after the
update. In a separate Rust run that built a fresh index from the same
nine sessions, “Amber violet” ranked first.

The combined score gets one recency multiplier, `1 + 1.5 × 2^(-age / 14 days)`,
before pagination. Age is clamped at zero. Newer timestamps break score ties.

## Identifier ranking in Blood

For plain queries like `repair OPS-7124`, Blood reranks the original matches
before pagination. Membership stays the same. A literal `OPS-7124` in the
title or body outranks a phrase match such as `OPS 7124`. For unseparated
codes like `DB5071`, adjacent swaps and likely transcription errors
(`o` → `0` or `i`/`l` → `1` beside a digit) get preference over other
one-edit matches. These guesses can favor the wrong session.

Each distinct code contributes its strongest signal once. The original
recency-adjusted score breaks ties. Codes must contain both ASCII letters
and digits and be 3–64 characters long. Each query word may contain at
most one internal `-` or `_`. Other punctuation, non-ASCII text, Boolean
operators or more than four distinct codes disable reranking. If the
auxiliary search hits its work limit, Blood uses the original ranking.
[identifier.py](../identifier.py) compares two builds on synthetic queries.

## Negation and incomplete input

The [comparison suite](../query_test.py) includes “Amber lantern”, “Amber
plume” and “Violet plume”. These results show why replacing every `NOT`
with a minus changes the matches:

| Query | Matching titles, in order |
|---|---|
| `amber NOT plume` | Amber lantern |
| `amber -plume` | Amber lantern, Amber plume |
| `amber AND -plume` | Amber lantern |
| `amber AND NOT plume` | None |
| `amber OR NOT plume` | Amber lantern, Amber plume |
| `amber AND -plume OR violet` | Violet plume, Amber lantern |
| `NOT amber OR NOT plume` | All six, newest first |
| `amber (-plume -lantern)` | Amber lantern, Amber plume |
| `amber /plume/ AND violet` | Violet plume, Amber lantern, Amber plume |
| `amber AND plume AND OR` | None |

In the parsed expression, `NOT plume` after whitespace excludes `plume`.
Next to an explicit Boolean operator, it acts as a negative-only subquery
with no positive match. A minus inside an `AND` group excludes the term
from that group. A purely negative query such as `-amber` scores the
complement against all sessions. The fuzzy branch can still add sessions
containing `amber`. Pass `--` before a query beginning with a minus.

A group of exclusions such as `(-plume -lantern)` has no positive match
when nested in another expression. At the root, Tantivy adds a match-all
scorer to an entirely negative expression. In `NOT amber OR NOT plume`,
neither alternative scores, so all six sessions tie before recency applies.

Rust disables regex search. In `amber /plume/ AND violet`, the regex
belongs to the conjunction with `violet`. Ignoring it leaves `amber` and
`violet` as alternatives. In `amber AND /plume/ AND violet`, both terms
remain required. When two Boolean operators appear together, the second
acts as a literal. For example, `amber AND OR` matches “Amber and or”.

While typing, an unfinished quote extends to the end of the input.
`"amber plume` still searches for a phrase. `(amber AND plume`,
`amber AND plume)` and `amber AND plume OR` preserve the conjunction.
The literal forms `amber,plume`, `amber\:plume` and `amber\ plume` also
search for a phrase. A punctuation-only operand such as `...` has no
match in the parsed expression. An unknown field such as `unknown:plume`
is skipped there. Neither rule removes pieces from the fuzzy branch.

## Limits

Run [query_test.py](../query_test.py) with the [sandbox setup](../measure.md)
and [Rust 2.17.1](https://github.com/angristan/fast-resume/releases/tag/v2.17.1).
Keep `compare.py` beside the script.

```sh
python3 -ISB blood/query_test.py "$frb" "$rust" --transpositions
```

The suite compares membership and order before and after updates and checks
pagination and statistics. It exits unsuccessfully on order differences as
well as failed checks. `--transpositions` adds two phrase cases. The app
sets `tantivy_slop` on parsed phrases with nonzero slop.

Each CLI invocation opens its own snapshot. A refresh or segment merge
between requests can change the ranking, even when the visible titles
are the same. Offset pagination can then repeat or skip a session. If
you need one consistent inventory, use a single `--json --all` request.

The fixtures cover a subset of Tantivy's lenient syntax:

- The picker and CLI recognize filters at token boundaries outside quoted
  phrases. For example, `"review agent:codex"` remains search text, even
  after changing the agent tab. Rust can extract a filter inside a phrase.
- Repeated negations, negative groups, adjacent operators, slash-delimited
  expressions, malformed boosts, ranges and special fields can differ.
- Tallyho stores directories as tags. Whole-directory terms in Rust's parsed
  expression can add matches or score beyond the substring alternative.
- Token length limits, Unicode case handling, differences in token counts, filter
  scores and equal timestamps can change ranking. Both implementations
  treat composed and decomposed accents as distinct spellings.
- Tallyho's 256-clause and 1,024-node limits apply across all alternatives,
  including repeated terms. The parser also limits the rewritten expression
  to 65,536 bytes and 32 nesting levels, including the outer group.
