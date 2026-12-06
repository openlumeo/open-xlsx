# Benchmark: Lumeo Office for Excel on Paper's harness

## The comparison with a model (Paper's method)

Paper Instruments published an eval of its own Office libraries: Harbor runs each task in a Docker
container, the OpenCode agent does the work with a library and its guide (a "skill"), and Paper's
unmodified grader scores the output. Lumeo was added to that harness as one more setup next to Paper's
(`02-paper-instruments`): the same tasks, images, agent, graders and models, with the library layer and
the guide swapped. Each of Paper's five models ran each of Paper's 19 xlsx tasks once per setup,
as in Paper's post.

| | Paper (paper-xlsx) | Lumeo (lumeo-xlsx) |
|---|---|---|
| Passed (5 models x 19 tasks x 1 trial) | 85/95 (89.5%) | 89/95 (93.7%) |
| Mean tokens per trial | 216,033 | 79,753 (-63%) |
| Cost of the graded trials | $13.38 | $6.36 (-52%) |
| Trials that opened raw package XML | 54/95 | 0/95 |

Paper's own post reports 83/95 for its setup. Tokens are input plus output as OpenCode reports them (cached input included); cost is
what OpenRouter reported.

Passed per model:

| Model | Paper | Lumeo |
|---|---|---|
| Opus 5 | 18/19 | 18/19 |
| GPT-5.6 Sol | 16/19 | 18/19 |
| Grok 4.6 | 16/19 | 18/19 |
| DeepSeek V4.1 Flash | 18/19 | 18/19 |
| GLM-5.3-Flash | 17/19 | 17/19 |

Lumeo's failures: the dropdown task on all five models (the grader expects openpyxl's data validation defaults; Lumeo keeps Excel's) and one formula spelling by GLM.

Each model ran each task once, so the differences in accuracy are not statistically significant.
The token and cost savings hold on every model.

Disclosures:

- The agent guide and the engine fixes were developed on these 19 tasks.
- Four ops (set_defined_name, delete_defined_name, set_validation_range, set_conditional_format_range) and the grow_adjacent option of insert_rows and insert_cols were added after the first GLM pilot run failed revenue-plan-row-insertion, one of these 19 tasks.
- An op example in the guide leaked part of one task's answer (B6 and Base/Upside/Downside, new-workbook-creation-control); it was fixed in commit 42b0584 of the development repository.

The scripts that built the Lumeo setup and ran and tabulated the trials are in `harbor/` (see
`harbor/README.md`). The runs themselves (Harbor job folders with every agent transcript)
are not in this repository.

## The same tasks without a model

`office-h2h/run_tasks.py` applies a fixed list of Lumeo ops to each of Paper's 19 xlsx tasks and grades the
output with the task's own grader, copied unmodified. With this repository's `lumeo-xlsx`, Lumeo passes 19/19.
The op lists were written by the engine's developers, with Paper's graders available
to them: they test what the engine can express, not what a model does with it.

```sh
cargo build --release -p lumeo-xlsx-cli
PAPER_EVALS=/path/to/paper-office-evals python3 -I bench/office-h2h/run_tasks.py
```

`PAPER_EVALS` defaults to `../paper-office-evals` (next to this repository). The runner grades with Python interpreters that `office-h2h/setup.sh` makes (`OPENPYXL_PY` and `PAPER_XLSX_PY` name other ones), and writes `office-h2h/results/tasks.json`.

## The engines head to head (no model)

`office-h2h/RESULTS.md` compares Lumeo with paper-xlsx directly, on generated and corpus
files. Highlights, losses included:

- Paper's 19 xlsx tasks, solved by fixed scripts and graded by Paper's graders (no model): Lumeo's JSON ops 19/19, hand-written paper-xlsx scripts 19/19. Lumeo changed fewer or the same number of package parts in every task.
- A 200,101-formula workbook (open, edit, save): Lumeo is 3.7-8.1x faster, but uses 1.1-1.7x MORE peak memory (445-590 MB against 338-396 MB), because it recalculates the whole workbook with IronCalc. Afterwards all 200,101 cached values are correct; paper-xlsx rewrites 22 of 26 parts and deletes every cached value, so a reader that does not recalculate sees no numbers.
- Formula values after an edit: 33 correct values for readers that never recalculate, against 0.
- Unsafe files: Lumeo refuses every hostile package, at about 8 MB of memory; paper-xlsx accepts both 300 MB zip bombs, a part named with an absolute path and a file with leading bytes.
- Where Paper is better: the whole openpyxl API (Lumeo's ops do not cover whole-row or column styles, new conditional-format rules, chartEx charts, or adding and removing chart series), lower memory on large workbooks, and no calculation engine to trust (Lumeo's values rest on IronCalc for every function a workbook uses).

## A note on names

These records were written in Lumeo Office's development repository, from which this repository is
exported. There the command was `lumeo-office`, the Python package `lumeo_office`, and commit hashes in
the records refer to its history. The Harbor scripts in `harbor/` are kept as they ran, with those names.
