"""A provider's models, read with the user's own key, for the app's model
picker (`freefall models --provider VENDOR --json`).

One GET of the vendor's model list at its configured address, with the key
the vendor's provider would send (from the environment, like the brain). No
prompt, screen or audio is sent. Each model is marked with the roles it can
take in Freefall:

- planner: plans from screenshots, so it must read images;
- decider: the fast yes/no model; any text model will do;
- stt: speech to text (push to talk).

`vision` is None where the vendor's list does not say; the picker shows
those as unknown rather than hiding them.
"""

from __future__ import annotations

import re
from dataclasses import asdict, dataclass
from typing import Any

import httpx

from .config import Config

TIMEOUT = httpx.Timeout(15.0)
USER_AGENT = "freefall-models/1"
MAX_MODELS = 400

# Vendors whose list is OpenAI's GET /models with a Bearer key.
OPENAI_STYLE = ("openai", "deepseek", "groq", "ollama", "lmstudio", "vllm", "openai-compatible")
VENDORS = OPENAI_STYLE + ("anthropic", "gemini", "openrouter", "vercel")
# Speech-to-text vendors the brain supports (audio/stt.make_stt).
STT_VENDORS = {"openai", "groq", "openai-compatible", "deepseek", "gemini"}

# Not chat models: never a planner or decider.
NOT_CHAT = re.compile(
    r"embed|tts|dall-e|image|moderation|davinci|babbage|sora|search|realtime|audio|whisper|transcribe|rerank|imagen|veo|aqa"
)
STT_NAME = re.compile(r"whisper|transcribe|asr")
# Known to read images, where the list itself does not say.
VISION_NAME = re.compile(
    r"gpt-4o|gpt-4\.1|gpt-5|gpt-6|^o[134]|computer-use|claude|gemini|vision|-vl|llava|pixtral|qwen.*vl|deepseek-flash"
)
TEXT_ONLY_NAME = re.compile(r"deepseek-v4-pro|deepseek-chat|deepseek-reasoner|gpt-3\.5")


class ModelListError(RuntimeError):
    pass


@dataclass
class VendorModel:
    id: str
    name: str
    vision: bool | None
    planner: bool
    decider: bool
    stt: bool


def _guess_vision(model_id: str) -> bool | None:
    m = model_id.lower()
    if TEXT_ONLY_NAME.search(m):
        return False
    if VISION_NAME.search(m):
        return True
    return None


def classify(vendor: str, model_id: str, name: str = "", vision: bool | None = None) -> VendorModel | None:
    """The roles of one listed model; None when it fits none of them."""
    low = model_id.lower()
    stt = vendor in STT_VENDORS and bool(STT_NAME.search(low))
    if vendor == "gemini" and "flash" in low and not NOT_CHAT.search(low):
        stt = True  # Gemini transcribes with its Flash models (audio/stt.GeminiTranscription)
    chat = not NOT_CHAT.search(low)
    if not chat and not stt:
        return None
    if vision is None:
        vision = _guess_vision(model_id) if chat else False
    return VendorModel(
        id=model_id,
        name=name or model_id,
        vision=vision,
        planner=chat and vision is not False,
        decider=chat,
        stt=stt,
    )


def _get(url: str, headers: dict[str, str]) -> Any:
    headers = {"user-agent": USER_AGENT, **headers}
    try:
        with httpx.Client(timeout=TIMEOUT) as c:
            r = c.get(url, headers=headers)
    except httpx.HTTPError as exc:
        raise ModelListError(f"cannot reach {url}: {type(exc).__name__}") from None
    if r.status_code in (401, 403):
        raise ModelListError("the key was refused: check it and save it again")
    if r.status_code >= 400:
        raise ModelListError(f"{url} answered {r.status_code}")
    try:
        return r.json()
    except ValueError:
        raise ModelListError(f"{url} did not answer with a model list") from None


def _entries(body: Any, key: str = "data") -> list[dict]:
    data = body.get(key) if isinstance(body, dict) else None
    if not isinstance(data, list):
        raise ModelListError("no model list in the answer")
    return [e for e in data if isinstance(e, dict)]


def list_models(vendor: str, cfg: Config) -> list[VendorModel]:
    if vendor not in VENDORS:
        raise ModelListError(f"cannot list models of {vendor!r}; pick one of: {', '.join(VENDORS)}")
    out: list[VendorModel] = []
    if vendor in ("openrouter", "vercel"):
        from . import catalog

        try:
            cat = catalog.load(vendor, cfg)
        except catalog.CatalogError as exc:
            raise ModelListError(str(exc)) from None
        for m in cat.models:
            vm = classify(vendor, m.id, m.name, m.vision)
            if vm:
                vm.planner = m.vision and m.tools
                out.append(vm)
        return out[:MAX_MODELS]
    base = cfg.base_url(vendor)
    key = cfg.api_key(vendor)
    if vendor == "anthropic":
        if not key:
            raise ModelListError("no Anthropic key")
        body = _get(f"{base}/models?limit=100", {"x-api-key": key, "anthropic-version": "2023-06-01"})
        for e in _entries(body):
            vm = classify(vendor, str(e.get("id", "")), str(e.get("display_name") or ""), True)
            if vm and vm.id:
                out.append(vm)
    elif vendor == "gemini":
        if not key:
            raise ModelListError("no Gemini key")
        body = _get(f"{base}/models?pageSize=200", {"x-goog-api-key": key})
        for e in _entries(body, "models"):
            if "generateContent" not in (e.get("supportedGenerationMethods") or []):
                continue
            mid = str(e.get("name", "")).removeprefix("models/")
            vm = classify(vendor, mid, str(e.get("displayName") or ""), True)
            if vm and mid:
                out.append(vm)
    else:
        if not key and vendor not in ("ollama", "lmstudio", "vllm", "openai-compatible"):
            raise ModelListError(f"no {vendor} key")
        headers = {"authorization": f"Bearer {key}"} if key else {}
        for e in _entries(_get(f"{base}/models", headers)):
            vm = classify(vendor, str(e.get("id", "")))
            if vm and vm.id:
                out.append(vm)
        if vendor == "deepseek" and not any(m.id == "asr" for m in out):
            # DeepSeek's speech model is not in its /models list.
            out.append(VendorModel("asr", "DeepSeek ASR", False, False, False, True))
    out.sort(key=lambda m: m.id)
    return out[:MAX_MODELS]


def to_json(vendor: str, models: list[VendorModel]) -> dict:
    return {"vendor": vendor, "models": [asdict(m) for m in models]}
