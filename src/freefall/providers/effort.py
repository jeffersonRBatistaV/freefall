"""Reasoning effort per model: the `@level` variant of a provider spec.

`deepseek:deepseek-flash@high` runs deepseek-flash with thinking on at high
effort; with no `@level` each provider keeps its own fast default (thinking
off or at its lowest where the vendor allows). Levels:

- off: no thinking (fastest); vendors that cannot turn it off use their lowest.
- low, medium, high: more thinking before the command lines; slower and, on
  paid APIs, more output tokens billed.

Each level adds room to the turn's output budget, since most vendors count
thinking against it.
"""

from __future__ import annotations

LEVELS = ("off", "low", "medium", "high")
# Thinking tokens on top of the turn's max_tokens.
EXTRA_TOKENS = {"off": 0, "low": 2048, "medium": 4096, "high": 8192}
# Gemini 2.x takes a token budget instead of a level.
GEMINI_BUDGET = {"low": 1024, "medium": 4096, "high": 8192}


def split_effort(model: str) -> tuple[str, str]:
    """"deepseek-flash@high" -> ("deepseek-flash", "high"). An `@` that is
    not followed by a known level stays part of the model id."""
    base, sep, level = model.rpartition("@")
    if sep and base and level.strip().lower() in LEVELS:
        return base, level.strip().lower()
    return model, ""


def extra_tokens(level: str) -> int:
    return EXTRA_TOKENS.get(level, 0)


def thinks(level: str) -> bool:
    return level in ("low", "medium", "high")


def apply(provider, level: str) -> None:
    """Set `level` on a provider just made by get_provider."""
    if not level:
        return
    provider.effort = level
    name = type(provider).__name__
    if name == "GeminiProvider":
        if thinks(level):
            model = provider.model.lower()
            if model.startswith("gemini-2"):
                provider.thinking = {"thinkingBudget": GEMINI_BUDGET[level]}
            else:
                provider.thinking = {"thinkingLevel": level}
    elif name == "ChatGPTProvider":
        provider.effort = level if thinks(level) else "low"
