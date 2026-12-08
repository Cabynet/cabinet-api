# Library summary projection

`GET /v1/bookmarks?summary=true` used to call `to_jsonb(b)` on the entire
bookmark row, then remove drawing/note documents and replace the full note
text with its 1,000-character preview. PostgreSQL still converted the large
values to JSON before discarding them.

The summary query now builds only the metadata and preview that the response
needs. Full-list and single-item reads continue returning full documents.
Cursor keys and metadata edit flags remain available internally.

## Local measurement

Before: main `b304961`. After: explicit summary projection in this change.
Both versions used the same benchmark on independent disposable databases.
Each case seeds 64 items and reads the first 20-item page with five warmups
and 30 timed samples. Timings cover `BookmarksService::list_bookmarks`,
including PostgreSQL and Rust deserialization/normalization; fixture setup,
authentication and measurement-output serialization are outside the timer.

| Workload | Before median | After median | Median change |
| --- | ---: | ---: | ---: |
| Notes: 256 KiB document plus 256 KiB note text | 10.792 ms | 2.403 ms | 4.49× faster |
| Drawings: 256 KiB document | 4.263 ms | 1.814 ms | 2.35× faster |
| Notes: 1 KiB document plus 1 KiB note text | 2.213 ms | 2.289 ms | +0.076 ms |
| Small link metadata | 2.300 ms | 1.658 ms | 1.39× faster |

Two earlier baseline runs measured large-note medians of 10.648/10.423 ms
and drawing medians of 4.265/4.150 ms. The initial optimized run measured
2.336 ms for notes and 1.867 ms for drawings. The large-document improvement
therefore repeated; the small-note case was approximately flat at this scale.

These are warm, sequential local debug-build measurements with synthetic,
highly compressible documents. They are not production throughput or
concurrency results. Tail latency is noisy; no timing threshold is enforced
by the test suite.

## Reproduction

Use an isolated test database and Redis as required by `tests/common/mod.rs`.
With that test environment configured:

```sh
cargo test --locked --test summary_performance_test \
  benchmark_large_document_summaries -- --ignored --nocapture --test-threads=1
```

Run the same committed benchmark on main and on this branch, excluding test
fixture creation from measurements. It emits `BENCHMARK` JSON records with
the dataset size, document size, median, p95 and serialized response size.
The benchmark is ignored by default to keep normal tests fast and stable.

## Correctness checks

The regular regression compares every serialized response field against
the full-item read after applying only the existing summary truncation.
It covers links, notes, drawings and files; extracted versus user-edited
HTML entities; Unicode preview length; private tags; viewer access; and
multi-page title cursors with stable totals and no missing/duplicate ids.

No schema migration, dependency change or cache is introduced.
