"""The exception raised for every Lumeo Office refusal."""

from __future__ import annotations

from typing import Any


class Refusal(Exception):
    """A structured refusal.

    Branch on ``kind`` (never on ``why``). ``options`` holds ready-to-run
    fixes: each is ``{"label": str, "ops": [...]}`` (pass ``ops`` to
    ``Document.commit``) or ``{"label": str, "call": {...}}`` (a different call).
    """

    def __init__(self, data: dict[str, Any]):
        self._data = dict(data)
        self.kind: str = data.get("kind", "internal")
        self.where_: str | None = data.get("where")
        self.why: str = data.get("why", "")
        self.retryable: bool = bool(data.get("retryable", False))
        self.options: list[dict[str, Any]] = list(data.get("options", []))
        where = f" at {self.where_}" if self.where_ else ""
        super().__init__(f"{self.kind}{where}: {self.why}")

    def to_dict(self) -> dict[str, Any]:
        """The refusal as JSON-ready data (same shape as the CLI and MCP output)."""
        return dict(self._data)
