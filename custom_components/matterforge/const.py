"""Constants of the MatterForge integration."""

from pathlib import Path

DOMAIN = "matterforge"
STATIC_URL = "/matterforge_static"

# Made by scripts/package-ha.sh
BIN = Path(__file__).parent / "bin"
WWW = Path(__file__).parent / "www"
PACKAGES = Path(__file__).parent / "packages"
SDKS = Path(__file__).parent / "sdks.json"
