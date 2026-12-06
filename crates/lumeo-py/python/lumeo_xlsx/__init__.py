"""Lumeo Office for Excel (lumeo-xlsx): let agents edit existing .xlsx files safely.

    import lumeo_xlsx
    doc = lumeo_xlsx.open("book.xlsx")   # or lumeo_xlsx.create("new.xlsx", sheets=["Summary"])
    doc.outline(budget=2000)
    receipt = doc.commit(ops, expect=doc.revision)
    assert doc.verify()["passed"]
    doc.save()

Every failure raises :class:`Refusal` with ``kind``, ``where_``, ``why``,
``retryable`` and ``options``. ``FORMATS`` lists the formats this build edits.
"""

from ._native import FORMATS, Document, __version__, create, open
from ._refusal import Refusal

FORMATS = tuple(FORMATS)

__all__ = ["Document", "FORMATS", "Refusal", "create", "open", "__version__"]
