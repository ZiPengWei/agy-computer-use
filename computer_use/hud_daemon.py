"""Cross-platform visual HUD overlay daemon entrypoint (macOS + Windows)."""

from __future__ import annotations

import argparse
import sys

from .hud import DEFAULT_HUD_HOST, DEFAULT_HUD_PORT


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(
        description="Transparent click-through visual HUD overlay for Computer Use."
    )
    parser.add_argument("--host", default=DEFAULT_HUD_HOST)
    parser.add_argument("--port", type=int, default=DEFAULT_HUD_PORT)
    args = parser.parse_args(argv)

    if sys.platform == "darwin":
        from .hud_macos import run_macos_hud_daemon

        run_macos_hud_daemon(host=args.host, port=args.port)
    elif sys.platform == "win32":
        from .hud_windows import run_windows_hud_daemon

        run_windows_hud_daemon(host=args.host, port=args.port)
    else:
        raise SystemExit(f"Visual HUD overlay is not supported on platform: {sys.platform}")


if __name__ == "__main__":
    main()
