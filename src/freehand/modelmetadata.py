"""Small, offline model capabilities shared by catalog sync and the connection editor."""
from __future__ import annotations

import json
from functools import lru_cache
from pathlib import Path
from typing import Any

LIMITS = ("context_window", "max_output_tokens")


def clean(value: Any) -> dict[str, Any]:
    """Only public, well-formed capability fields may reach the connection editor."""
    if not isinstance(value, dict):
        return {}
    result = {k: value[k] for k in LIMITS if type(value.get(k)) is int and 0 < value[k] <= 100_000_000}
    modalities = value.get("input_modalities")
    if isinstance(modalities, list) and modalities and all(isinstance(m, str) and m for m in modalities):
        result["input_modalities"] = sorted(set(modalities))
    if type(value.get("reasoning")) is bool:
        result["reasoning"] = value["reasoning"]
    return result


def capabilities(info: dict[str, Any]) -> dict[str, Any]:
    limits = info.get("limit") if isinstance(info.get("limit"), dict) else {}
    modalities = info.get("modalities") if isinstance(info.get("modalities"), dict) else {}
    return clean({"context_window": limits.get("context"), "max_output_tokens": limits.get("output"),
                  "input_modalities": modalities.get("input"), "reasoning": info.get("reasoning")})


def build(catalog: dict[str, Any]) -> dict[str, dict[str, Any]]:
    """Keep exact IDs; add bare aliases only when they cannot shadow an exact ID.

    Different hosts publish different limits for the same ID. Use the smallest reported limit rather than let
    catalog iteration order pick a host's larger allowance. These remain editable suggestions, not service facts.
    """
    groups: dict[str, list[dict[str, Any]]] = {}
    for provider in catalog.values():
        models = provider.get("models") if isinstance(provider, dict) else None
        if not isinstance(models, dict):
            continue
        for name, info in models.items():
            if isinstance(name, str) and name and isinstance(info, dict):
                entry = capabilities(info)
                if entry:
                    groups.setdefault(name, []).append(entry)
    aliases: dict[str, list[dict[str, Any]]] = {}
    for name, entries in groups.items():
        bare = name.rsplit("/", 1)[-1]
        if bare and bare not in groups:
            aliases.setdefault(bare, []).extend(entries)
    result = {}
    for name, entries in sorted({**groups, **aliases}.items()):
        merged: dict[str, Any] = {}
        for key in LIMITS:
            values = [entry[key] for entry in entries if key in entry]
            if values:
                merged[key] = min(values)
        inputs = [set(entry["input_modalities"]) for entry in entries if "input_modalities" in entry]
        if inputs:
            merged["input_modalities"] = sorted(set.intersection(*inputs))
        reasoning = [entry["reasoning"] for entry in entries if "reasoning" in entry]
        if reasoning:
            merged["reasoning"] = all(reasoning)
        result[name] = clean(merged)
    return result


@lru_cache(maxsize=1)
def bundled() -> dict[str, dict[str, Any]]:
    # No refresh here: installing, building and using Freehand must not depend on the catalog service being up.
    try:
        data = json.loads(Path(__file__).with_name("model-metadata.json").read_text(encoding="utf-8"))
        models = data.get("models") if isinstance(data, dict) else None
        return {name: clean(info) for name, info in models.items()} if isinstance(models, dict) else {}
    except (OSError, ValueError):
        return {}


def lookup(model: str) -> dict[str, Any]:
    return clean(bundled().get(model))
