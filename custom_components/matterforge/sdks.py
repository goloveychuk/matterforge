"""The firmware SDKs that builds in the browser link against.

`sdks.json` has the exact URL and SHA-256 of each, from when this version was packaged. Browsers cannot get files of a
GitHub release themselves, so they come through here.
"""

import asyncio
from collections import defaultdict
import hashlib
from http import HTTPStatus
import json
import logging
from pathlib import Path
from typing import TypedDict

from aiohttp import ClientError, ClientSession, ClientTimeout, web

from homeassistant.components.http import HomeAssistantView
from homeassistant.core import HomeAssistant
from homeassistant.helpers.aiohttp_client import async_get_clientsession

from .const import DOMAIN, SDKS, STATIC_URL, WWW

_LOGGER = logging.getLogger(__name__)

DOWNLOAD_TIMEOUT = ClientTimeout(total=600, sock_connect=30, sock_read=60)


class Sdk(TypedDict):
    """An archive of this version."""

    sha256: str
    bytes: int
    # None: it is in the package
    url: str | None


def load_sdks() -> dict[str, Sdk]:
    """Return the archives by file name."""
    sdks: dict[str, Sdk] = json.loads(SDKS.read_text(encoding="utf-8"))
    return sdks


class SdkError(Exception):
    """An archive is not available."""


class SdkView(HomeAssistantView):
    """Serves the archives, downloading each once.

    Without a login, as the workers of the page have none: the files are public, and only those in `sdks.json` exist here.
    """

    url = f"{STATIC_URL}/sdks/{{file}}"
    name = "matterforge:sdks"
    requires_auth = False

    def __init__(self, hass: HomeAssistant, sdks: dict[str, Sdk]) -> None:
        """Keep downloads in the cache, which backups leave out."""
        self._hass = hass
        self._sdks = sdks
        self._cache = Path(hass.config.cache_path(DOMAIN, "sdks"))
        self._locks: defaultdict[str, asyncio.Lock] = defaultdict(asyncio.Lock)

    async def get(self, request: web.Request, file: str) -> web.StreamResponse:
        """Return an archive."""
        if (sdk := self._sdks.get(file)) is None:
            return web.Response(
                text="this version of MatterForge comes without it",
                status=HTTPStatus.NOT_FOUND,
            )
        if sdk["url"] is None:
            path = WWW / "sdks" / file
        else:
            try:
                path = await self._cached(sdk, sdk["url"])
            except SdkError as err:
                _LOGGER.error("%s: %s", file, err)
                return web.Response(text=str(err), status=HTTPStatus.BAD_GATEWAY)
        return web.FileResponse(
            path, headers={"Content-Type": "application/octet-stream"}
        )

    async def _cached(self, sdk: Sdk, url: str) -> Path:
        path = self._cache / f"{sdk['sha256']}.tar.gz"
        async with self._locks[sdk["sha256"]]:
            if not await self._hass.async_add_executor_job(_is_intact, path, sdk):
                data = await _download(async_get_clientsession(self._hass), sdk, url)
                used = {other["sha256"] for other in self._sdks.values()}
                try:
                    await self._hass.async_add_executor_job(_store, path, data, used)
                except OSError as err:
                    raise SdkError(f"Home Assistant cannot store it: {err}") from err
        return path


async def _download(session: ClientSession, sdk: Sdk, url: str) -> bytearray:
    data = bytearray()
    try:
        async with session.get(url, timeout=DOWNLOAD_TIMEOUT) as response:
            response.raise_for_status()
            async for chunk in response.content.iter_chunked(1 << 16):
                data += chunk
                if len(data) > sdk["bytes"]:
                    break
    except (ClientError, TimeoutError) as err:
        reason = str(err) or type(err).__name__
        raise SdkError(f"Home Assistant cannot download {url}: {reason}") from err
    if hashlib.sha256(data).hexdigest() != sdk["sha256"]:
        raise SdkError(f"{url} is not the file that this version was made with")
    return data


def _is_intact(path: Path, sdk: Sdk) -> bool:
    try:
        return hashlib.sha256(path.read_bytes()).hexdigest() == sdk["sha256"]
    except OSError:
        return False


def _store(path: Path, data: bytearray, used: set[str]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(".new")
    temporary.write_bytes(data)
    temporary.replace(path)
    # Those of older versions
    for other in path.parent.glob("*.tar.gz"):
        if other.name.removesuffix(".tar.gz") not in used:
            other.unlink()
