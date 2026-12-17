# Name search benchmark

Test: `crates/openpoly-search/tests/bench_name.rs` (ignored by default). It builds a synthetic library of 50,000 assets. Each name is made of three words, a unique 6-letter code, a number and `_4K`, which gives a vocabulary of about 50k tokens. Each asset has a two-level folder path.

```
build.cmd test -p openpoly-search --release --test bench_name -- --ignored --nocapture
```

## Change

`NameIndex` used to tokenize and score each entry separately. Now:
- Tokens are stored once in a shared vocabulary, and each asset keeps only token ids.
- Folder names are stored once in a folder table.
- For each query token, one pass over the vocabulary (in parallel with rayon) records its equal, prefix or substring match and its bounded edit distance. Scoring an asset then only looks up these results.
- Each distinct folder is scored once per query.
- The top `limit` hits are picked with `select_nth_unstable` before sorting.

Scores, tiers and tie order did not change; the existing unit tests pass unchanged.

## Results (release, i7 desktop, 50k assets, limit 500, scope = all 50k ids)

| Query | Before | After |
| --- | --- | --- |
| wood | 171.7 ms | 3.6 ms |
| wood planks | 136.3 ms | 6.0 ms |
| concrte (typo) | 155.2 ms | 4.9 ms |
| terrazzo floor | 154.3 ms | 7.1 ms |
| rock 4k | 115.0 ms | 5.7 ms |
| xyzzy (no hits) | 124.3 ms | 7.5 ms |
| m | 72.5 ms | 6.8 ms |
| painted brick wall | 151.5 ms | 7.9 ms |

The "Before" column was measured without the unique per-asset codes, which made its vocabulary smaller. Building the index for 50k assets takes 0.2–0.45 s and runs after each scan, off the UI thread. The test fails if the worst query takes more than 50 ms. While other streams were compiling on the same machine, single runs went as high as 79 ms.
