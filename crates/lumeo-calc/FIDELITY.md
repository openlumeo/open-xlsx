# lumeo-calc fidelity

How often IronCalc 0.9.1 (through `lumeo_calc::certify`) reproduces the values
that are cached in real workbooks. Measured 2026-11-20 on this commit.

## Headline

| measure | result |
|---|---|
| Corpus formula cells (17 Paper Office eval `.xlsx` files) | 74 |
| ...with a cached value to compare against | 25 |
| **Strict match rate vs cached values** | **20 / 25 = 80.0%** |
| Divergences where IronCalc is wrong | 3 (all `[@Column]` this-row structured references) |
| Divergences where the cache is wrong and IronCalc is right | 2 (typo'd function `SUL`, so Excel also gives `#NAME?`) |
| Cells with no cached value, checked by hand against the inputs | 49 / 49 correct |
| Files refused / panics | 0 / 0 |
| Generated function-coverage workbook (56 formulas, Python oracle) | 54 / 56 = 96.4% |

Read these numbers with their limits:

- **The corpus is small and its formulas are simple.** The 74 formula cells are
  arithmetic, `SUM`, `AVERAGE`, `INDEX`/`COLUMNS`, cross-sheet references, one
  named range and structured references. This says nothing yet about large
  real-world financial models (deep `LOOKUP` chains, `OFFSET`/`INDIRECT`
  dynamic ranges, array formulas, data tables, iterative calc).
- **Two thirds of the corpus cells have no cached value** (`<v/>` or no `<v>`):
  these fixtures were saved by tools that blank caches. They can't be
  certified; I checked all 49 computed values by hand against the sheet inputs
  (tables below), and the test suite pins a sample of them.
- The 80.0% is the strict number: every divergence counts against IronCalc,
  including the two where the cached value is the thing that is wrong.

## Method

`certify(xlsx)` reads every cell that has an `<f>` element (shared-formula
children included) and its cached `<v>`/`<is>` value directly from the package
XML with quick-xml (independent of IronCalc). It then loads the same bytes into
IronCalc, evaluates the whole workbook once and compares per cell:
numbers within relative 1e-9 or absolute 1e-9, text exactly, booleans exactly,
errors by code. IronCalc only computes; it never writes a file.

IronCalc is handed an in-memory copy with three neutral fixes (see
`src/prepare.rs`): formula cells get the default `t="n"` (otherwise IronCalc
prints to stdout for every blanked formula cell), worksheet comment
relationships are dropped (IronCalc fails to load files whose comment target
is absolute, e.g. `copy-format-extension`), and a minimal `styles.xml` is added
if missing. Without the comment fix, `copy-format-extension` is refused.

Reproduce:

```
cargo run -q -p lumeo-calc --example fidelity -- tests/corpus/paper-evals
cargo run -q -p lumeo-calc --example fidelity -- crates/lumeo-calc/tests/fixtures
```

`tests/calc.rs::corpus_never_panics_and_matches_fidelity_md` pins the corpus
totals (74 / 20 / 5 / 49), so this file must be regenerated when they move.

## Corpus: Paper Office evals (`tests/corpus/paper-evals`, MIT)

| file | formula cells | with cached value | matched | diverged | no cached value | unsupported functions |
|---|---:|---:|---:|---:|---:|---|
| chart-series-update--chart-model.xlsx | 0 | 0 | 0 | 0 | 0 | - |
| copy-format-extension--format-extension.xlsx | 1 | 1 | 1 | 0 | 0 | - |
| cover-update-with-threaded-review--review-workbook.xlsx | 0 | 0 | 0 | 0 | 0 | - |
| data-only-formula-custody--cached-model.xlsx | 2 | 2 | 2 | 0 | 0 | - |
| discontinued-product-row-deletion--discontinued-plan.xlsx | 7 | 7 | 7 | 0 | 0 | - |
| forecast-quarter-column-insertion--quarterly-forecast.xlsx | 10 | 0 | 0 | 0 | 10 | - |
| formula-error-review--monthly-close.xlsx | 4 | 0 | 0 | 0 | 4 | - |
| formula-fed-pivot-update--formula-pivot-sales.xlsx | 2 | 2 | 2 | 0 | 0 | - |
| formula-repair-with-x14-validation--intake-and-summary.xlsx | 2 | 2 | 0 | 2 | 0 | SUL |
| isolated-image-replacement--chart-model.xlsx | 0 | 0 | 0 | 0 | 0 | - |
| operating-model-sheet-rename--operating-model.xlsx | 5 | 0 | 0 | 0 | 5 | - |
| pivot-source-edit-with-stale-cache--pivot-sales.xlsx | 0 | 0 | 0 | 0 | 0 | - |
| protected-input-format-update--protected-inputs.xlsx | 3 | 0 | 0 | 0 | 3 | - |
| regional-hiring-input-update--hiring-plan.xlsx | 27 | 0 | 0 | 0 | 27 | - |
| revenue-plan-row-insertion--revenue-plan.xlsx | 5 | 5 | 5 | 0 | 0 | - |
| structured-reference-cache-invalidation--structured-cache.xlsx | 6 | 6 | 3 | 3 | 0 | - |
| validation-guided-input--validated-request.xlsx | 0 | 0 | 0 | 0 | 0 | - |
| **total (17 files, 0 refused)** | **74** | **25** | **20** | **5** | **49** | |

Match rate over cells with a cached value: 20/25 = 80.0%

### forecast-quarter-column-insertion--quarterly-forecast.xlsx: computed values for cells with no cached value

| cell | IronCalc |
|---|---|
| Forecast!F2 | 478 |
| Forecast!B3 | 62 |
| Forecast!C3 | 69.44 |
| Forecast!D3 | 78.12 |
| Forecast!E3 | 86.8 |
| Forecast!F3 | 296.36 |
| Forecast!F4 | 109 |
| Summary!B1 | 478 |
| Summary!B2 | 109 |
| Summary!B3 | 140 |

### formula-error-review--monthly-close.xlsx: computed values for cells with no cached value

| cell | IronCalc |
|---|---|
| Close!B3 | #REF! |
| Close!B5 | #VALUE! |
| Close!B6 | "If you see #REF! or #SPILL!, contact Finance" |
| Close!B7 | 2 |

### formula-repair-with-x14-validation--intake-and-summary.xlsx: divergences

| cell | cached | IronCalc |
|---|---|---|
| Summary!N18 | 220 | #NAME? |
| Summary!N22 | 165 | #NAME? |

### formula-repair-with-x14-validation--intake-and-summary.xlsx: warnings

- Summary!N18 calls SUL which IronCalc does not implement; its computed value is not trustworthy, keep the cached value
- Summary!N22 calls SUL which IronCalc does not implement; its computed value is not trustworthy, keep the cached value

### operating-model-sheet-rename--operating-model.xlsx: computed values for cells with no cached value

| cell | IronCalc |
|---|---|
| Ops Model!E2 | 397 |
| Ops Model!E3 | 0.92 |
| Ops Model!E4 | 21 |
| Dashboard!B1 | 397 |
| Dashboard!B2 | 21 |

### protected-input-format-update--protected-inputs.xlsx: computed values for cells with no cached value

| cell | IronCalc |
|---|---|
| Inputs!C2 | 12000 |
| Inputs!C3 | 6000 |
| Inputs!C4 | 3000 |

### regional-hiring-input-update--hiring-plan.xlsx: computed values for cells with no cached value

| cell | IronCalc |
|---|---|
| Overview!B5 | 284 |
| Overview!B6 | 296 |
| Overview!B7 | 303 |
| FY2026 Plan!E3 | 117 |
| FY2026 Plan!E4 | 80 |
| FY2026 Plan!E5 | 54 |
| FY2026 Plan!E6 | 33 |
| FY2026 Plan!B7 | 265 |
| FY2026 Plan!C7 | 30 |
| FY2026 Plan!D7 | 11 |
| FY2026 Plan!E7 | 284 |
| FY2027 Plan!E3 | 123 |
| FY2027 Plan!E4 | 82 |
| FY2027 Plan!E5 | 57 |
| FY2027 Plan!E6 | 34 |
| FY2027 Plan!B7 | 265 |
| FY2027 Plan!C7 | 42 |
| FY2027 Plan!D7 | 11 |
| FY2027 Plan!E7 | 296 |
| FY2028 Outlook!E3 | 125 |
| FY2028 Outlook!E4 | 84 |
| FY2028 Outlook!E5 | 59 |
| FY2028 Outlook!E6 | 35 |
| FY2028 Outlook!B7 | 265 |
| FY2028 Outlook!C7 | 49 |
| FY2028 Outlook!D7 | 11 |
| FY2028 Outlook!E7 | 303 |

### structured-reference-cache-invalidation--structured-cache.xlsx: divergences

| cell | cached | IronCalc |
|---|---|---|
| Inputs!C2 | 200 | #ERROR! |
| Inputs!C3 | 400 | #ERROR! |
| Inputs!D5 | 900 | #ERROR! |

### structured-reference-cache-invalidation--structured-cache.xlsx: warnings

- Inputs!C2: IronCalc could not parse this formula or one it depends on (Error parsing [@Amount]*2: Unexpected token: '[' (origin Inputs!C2)); keep the cached value
- Inputs!C3: IronCalc could not parse this formula or one it depends on (Error parsing [@Amount]*2: Unexpected token: '[' (origin Inputs!C3)); keep the cached value
- Inputs!D5: IronCalc could not parse this formula or one it depends on (Error parsing [@Amount]*2: Unexpected token: '[' (origin Inputs!C2)); keep the cached value

### Why each divergence happens

- `structured-reference-cache-invalidation` `Inputs!C2`, `Inputs!C3`
  (`=[@Amount]*2`): IronCalc 0.9.1 cannot parse the this-row shorthand
  `[@Column]` (it parses `InputsTable[Amount]` and `InputsTable[[#Data],[Amount]]`,
  which match). **IronCalc gap.**
- `structured-reference-cache-invalidation` `Inputs!D5`
  (`=SUM(InputsTable[[Amount]:[Annualized]])`): correct formula, but the
  `Annualized` column is C2:C3 above, so the `#ERROR!` propagates.
  **Consequence of the same gap.**
- `formula-repair-with-x14-validation` `Summary!N18`, `Summary!N22`
  (`=SUL(B18:M18)`): `SUL` is not an Excel function; Excel itself shows
  `#NAME?`. The cached 220 / 165 were written by the fixture's author (not even
  `SUM(B18:M18)` = 350). **Cache is wrong, IronCalc is right.** `SUL` shows up
  in `unsupported_functions` because the detector can't tell a typo from a real
  function IronCalc lacks.

## Generated workbooks (`crates/lumeo-calc/tests/fixtures`)

`gen_fixtures.py` writes formulas with openpyxl and injects cached values
computed in plain Python (an oracle independent of IronCalc).

- `functions.xlsx`: 56 formulas over ~50 common functions (aggregates,
  conditional aggregates, lookups incl. `XLOOKUP`, text, dates incl.
  `EOMONTH`/`EDATE`/`NETWORKDAYS`, `PMT`/`NPV`, logic, errors). **54 / 56 match.**
  - `Funcs!B34` `TEXTJOIN(",",TRUE,"a","","b")`: Python/Excel `"a,b"`, IronCalc
    `"a,,b"` (ignore_empty does not skip empty-string literals). **IronCalc bug.**
  - `Funcs!B53` `Data!C1*Rate` with `Rate` defined as the constant `0.07`:
    IronCalc `#NAME?` ("Defined name \"Rate\" is not a reference"). IronCalc only
    evaluates defined names that are cell/range references or LAMBDAs.
    **IronCalc gap**; `recalc` now emits a warning for such cells.
- `whatif.xlsx`: 17 formulas, deliberately seeded with one stale cache (999),
  one missing cache and one unsupported function (`FILTERXML`), so its match
  rate (14 / 16) is a test of the detector, not of IronCalc.

## Unsupported functions seen

| where | function | note |
|---|---|---|
| corpus `formula-repair-with-x14-validation` | `SUL` | typo, not a real function |
| generated `whatif.xlsx` | `FILTERXML` | real Excel function IronCalc 0.9.1 lacks |

Detection scans formula text for `NAME(` calls (skipping strings, quoted sheet
names, structured-reference brackets, defined-name/LAMBDA calls) and checks each
against IronCalc's own function table. Data-table formulas (`<f t="dataTable">`)
are reported as `TABLE`. Other real functions IronCalc 0.9.1 lacks include
`GETPIVOTDATA`, `WEBSERVICE` and `CUBEVALUE`.

## Known gaps (not covered by these numbers)

- `[@Column]` structured references, constant/formula defined names (e.g.
  `OFFSET`-based dynamic ranges), `TEXTJOIN` ignore_empty: confirmed IronCalc
  gaps above. A rewrite of `[@Col]` to `Table[@Col]` in the compute copy is a
  candidate fix, not implemented.
- Volatile functions (`NOW`, `TODAY`, `RAND`...) will always diverge; `recalc`
  warns when they are present.
- 1904 date system workbooks: IronCalc uses 1900 serials; `recalc` warns.
- Cells IronCalc can't compute come back as `#N/IMPL`, `#CIRC!` or `#ERROR!`,
  which are not Excel errors; `recalc` warns per cell so the writer can keep
  the cached value instead.
- IronCalc's importer still `println!`s for a few style/colour oddities and
  for `t="d"` cells. The compute copy removes the per-blanked-cell case only;
  the rest would reach stdout of the host process.

## How callers use these gaps

`recalc` names every cell in the gaps above in `untrusted` (cell -> short reason:
unsupported function, `#N/IMPL`, `#CIRC!`, `#ERROR!`, a defined name IronCalc cannot
evaluate) and sets `untrusted_workbook` for 1904-date workbooks. lumeo-xlsx never
writes such a value into the file and never shows it on read, and treats every
cell that depends on one the same way (`XlsxEngine::fill_stale`, computed reads):
those cells stay cleared for Excel, and a read reports them as `uncomputed` with
the reason.
