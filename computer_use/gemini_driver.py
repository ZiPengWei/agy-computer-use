"""Optional Gemini multimodal driver for direct macOS desktop control.

Uses `google-genai` (default model: `gemini-4-hydrogen`). Supports both the GA
Interactions API (`google-genai >= 3.0`) and `models.generate_content`
(`google-genai 1.x`).
"""

from __future__ import annotations

import base64
import os
import uuid
from typing import Any

from .loop import (
    DESKTOP_SYSTEM_INSTRUCTIONS,
    DriverDecision,
    EXEC_PY_TOOL_DECLARATION,
    ToolCallRequest,
    ToolCallResult,
)

DEFAULT_GEMINI_MODEL = "gemini-4-hydrogen"


def _parse_version_tuple(version_str: str) -> tuple[int, int]:
    parts: list[int] = []
    for piece in version_str.split(".")[:2]:
        digits = "".join(ch for ch in piece if ch.isdigit())
        parts.append(int(digits) if digits else 0)
    while len(parts) < 2:
        parts.append(0)
    return parts[0], parts[1]


def _extract_png_b64(image_url: str) -> str:
    prefix = "data:image/png;base64,"
    if image_url.startswith(prefix):
        return image_url[len(prefix) :]
    return image_url


class GeminiDriver:
    """Multimodal Gemini driver implementing the ComputerUseDriver protocol."""

    def __init__(
        self,
        *,
        model: str = DEFAULT_GEMINI_MODEL,
        api_key: str | None = None,
        system_instruction: str = DESKTOP_SYSTEM_INSTRUCTIONS,
        prefer_interactions: bool = True,
    ) -> None:
        resolved_key = (
            api_key
            or os.environ.get("GEMINI_API_KEY")
            or os.environ.get("GOOGLE_API_KEY")
        )
        if not resolved_key:
            raise RuntimeError(
                "未检测到 GEMINI_API_KEY（或 GOOGLE_API_KEY）。"
                "如需使用 Gemini API 自动驱动循环，请先配置环境变量；"
                "若由当前 Agent 直接操控电脑，请使用 `python3 -m computer_use.cli step`。"
            )

        from google import genai  # type: ignore

        self._genai = genai
        self.model = model
        self.system_instruction = system_instruction
        self._client = genai.Client(api_key=resolved_key)
        sdk_ver = _parse_version_tuple(getattr(genai, "__version__", "0.0"))
        self._use_interactions = (
            prefer_interactions
            and sdk_ver >= (3, 0)
            and hasattr(self._client, "interactions")
        )
        self._previous_interaction_id: str | None = None
        self._contents: list[Any] = []

    def next_turn(
        self,
        *,
        turn_index: int,
        prompt: str,
        last_results: list[ToolCallResult] | None,
    ) -> DriverDecision:
        if self._use_interactions:
            return self._next_turn_interactions(prompt=prompt, last_results=last_results)
        return self._next_turn_generate_content(prompt=prompt, last_results=last_results)

    def _next_turn_interactions(
        self,
        *,
        prompt: str,
        last_results: list[ToolCallResult] | None,
    ) -> DriverDecision:
        if last_results is None:
            interaction_input: Any = prompt
        else:
            result_steps: list[dict[str, Any]] = []
            for item in last_results:
                blocks: list[dict[str, Any]] = []
                for obs in item.turn_output.output:
                    if obs.get("type") == "input_text":
                        blocks.append({"type": "text", "text": obs["text"]})
                    elif obs.get("type") == "input_image":
                        blocks.append(
                            {
                                "type": "image",
                                "data": _extract_png_b64(obs["image_url"]),
                                "mime_type": "image/png",
                            }
                        )
                result_steps.append(
                    {
                        "type": "function_result",
                        "call_id": item.call_id,
                        "name": item.name,
                        "result": blocks,
                        "is_error": item.turn_output.is_error,
                    }
                )
            interaction_input = result_steps

        kwargs: dict[str, Any] = {
            "model": self.model,
            "input": interaction_input,
            "tools": [EXEC_PY_TOOL_DECLARATION],
            "system_instruction": self.system_instruction,
        }
        if self._previous_interaction_id is not None:
            kwargs["previous_interaction_id"] = self._previous_interaction_id

        interaction = self._client.interactions.create(**kwargs)
        self._previous_interaction_id = getattr(interaction, "id", None)

        tool_calls: list[ToolCallRequest] = []
        for step in getattr(interaction, "steps", None) or []:
            if getattr(step, "type", None) == "function_call":
                raw_args = getattr(step, "arguments", None) or {}
                tool_calls.append(
                    ToolCallRequest(
                        call_id=getattr(step, "id", None) or str(uuid.uuid4()),
                        name=getattr(step, "name", ""),
                        arguments=dict(raw_args),
                    )
                )

        if tool_calls:
            return DriverDecision(tool_calls=tool_calls)
        return DriverDecision(final_text=getattr(interaction, "output_text", None) or "")

    def _next_turn_generate_content(
        self,
        *,
        prompt: str,
        last_results: list[ToolCallResult] | None,
    ) -> DriverDecision:
        from google.genai import types  # type: ignore

        fn_decl = types.FunctionDeclaration(
            name=EXEC_PY_TOOL_DECLARATION["name"],
            description=EXEC_PY_TOOL_DECLARATION["description"],
            parameters_json_schema=EXEC_PY_TOOL_DECLARATION["parameters"],
        )
        tool = types.Tool(function_declarations=[fn_decl])

        if last_results is None:
            self._contents = [
                types.Content(role="user", parts=[types.Part.from_text(text=prompt)])
            ]
        else:
            tool_parts: list[Any] = []
            image_parts: list[Any] = []
            for item in last_results:
                text_payload = "\n".join(item.turn_output.texts) or "(ok)"
                tool_parts.append(
                    types.Part.from_function_response(
                        name=item.name,
                        response={
                            "result": text_payload,
                            "is_error": item.turn_output.is_error,
                            "screen_size": item.turn_output.screen_size,
                            "active_app": item.turn_output.active_app,
                            "image_count": len(item.turn_output.images),
                        },
                    )
                )
                for img in item.turn_output.images:
                    png_bytes = base64.b64decode(_extract_png_b64(img["image_url"]))
                    image_parts.append(
                        types.Part.from_bytes(data=png_bytes, mime_type="image/png")
                    )

            self._contents.append(types.Content(role="user", parts=tool_parts))
            if image_parts:
                self._contents.append(
                    types.Content(
                        role="user",
                        parts=[
                            types.Part.from_text(
                                text="Live macOS desktop screenshot(s) returned by display() at original resolution:"
                            ),
                            *image_parts,
                        ],
                    )
                )

        response = self._client.models.generate_content(
            model=self.model,
            contents=self._contents,
            config=types.GenerateContentConfig(
                tools=[tool],
                system_instruction=self.system_instruction,
            ),
        )

        candidates = getattr(response, "candidates", None) or []
        if candidates and getattr(candidates[0], "content", None) is not None:
            self._contents.append(candidates[0].content)

        fn_calls = getattr(response, "function_calls", None) or []
        if fn_calls:
            requests: list[ToolCallRequest] = []
            for fc in fn_calls:
                requests.append(
                    ToolCallRequest(
                        call_id=getattr(fc, "id", None) or str(uuid.uuid4()),
                        name=getattr(fc, "name", ""),
                        arguments=dict(getattr(fc, "args", None) or {}),
                    )
                )
            return DriverDecision(tool_calls=requests)

        return DriverDecision(final_text=getattr(response, "text", None) or "")
