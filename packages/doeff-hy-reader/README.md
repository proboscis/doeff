# doeff-hy-reader

The native module doeff-hy calls to read Hy source with the Rust Hy reader (`import doeff_hy_reader`): a PyO3 extension that returns the forms of a source as a flat,
pre-order list of rows. The Python side builds `hy.models` from the rows with Hy's own functions (`as_identifier`, the model types), so Hy's rules for numbers, dotted
names and strings keep one definition, and only the character-by-character reading (`hy.reader`'s `getc` loop) moves to Rust.

```python
import doeff_hy_reader

reason, rows = doeff_hy_reader.read_forms("(print \"hi\")")
# reason == "", rows == [("expr", 1, 1, 1, 12, "", 2), ("identifier", 1, 2, 1, 6, "print", 0), ("string", 1, 8, 1, 11, '"hi"', 0)]
```

Where the Rust reader could read a source differently from Hy (a reader macro, a broken spot, an identifier Hy ends earlier, a `#_` form Hy reads through, an f-string whose
field Hy may end elsewhere), `read_forms` reads nothing and says why (`"issues"` or `"tagged"`); the caller then reads the source with `hy.reader`. The reading itself is
doeff-indexer's `Reader::read_all` (the library only: the module needs no Python on the indexer's side).

It is built through `doeff_cargo_backend.py` (ADR-DOE-BUILD-001) like doeff-job and loads on free-threaded Python 3.14t without turning the GIL back on. It is not released
on PyPI; doeff-hy uses it when it is installed (`packages/doeff-hy/src/doeff_hy_bytecode_guard/_rust_read.py`).
