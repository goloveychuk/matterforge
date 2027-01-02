"""Runs `matterforge serve`, which holds the device projects and builds their firmware."""

import asyncio
from collections import deque
import contextlib
from http import HTTPStatus
import json
import logging
from pathlib import Path
import platform
import socket
from typing import Any

from aiohttp import ClientError, ClientSession, ClientTimeout

from homeassistant.core import HomeAssistant
from homeassistant.exceptions import (
    ConfigEntryError,
    ConfigEntryNotReady,
    HomeAssistantError,
)

from .const import BIN, DOMAIN, PACKAGES, SDKS

_LOGGER = logging.getLogger(__name__)

START_TIMEOUT = 20
STOP_TIMEOUT = 10
RESTART_DELAYS = (1, 5, 30, 60)
MACHINES = {"arm64": "aarch64", "amd64": "x86_64"}


def _prepare(storage: Path) -> tuple[Path, Path]:
    machine = platform.machine().lower()
    machine = MACHINES.get(machine, machine)
    binary = BIN / f"matterforge-{machine}"
    linker = BIN / f"ld-{machine}"
    if not binary.is_file():
        raise ConfigEntryError(
            translation_domain=DOMAIN,
            translation_key="not_packaged",
            translation_placeholders={"machine": machine},
        )
    # The Marketplace unpacks files without their mode
    for program in (binary, linker):
        program.chmod(0o755)
    # Has the keys of the fabric
    storage.mkdir(mode=0o700, parents=True, exist_ok=True)
    return binary, linker


def _free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


class ServerError(HomeAssistantError):
    """The server refused a request, and said why."""


class Server:
    """The server process, started again if it ends."""

    def __init__(self, hass: HomeAssistant, session: ClientSession) -> None:
        """Keep everything in the configuration, which backups include."""
        self._hass = hass
        self._session = session
        self._fabric = Path(hass.config.path(".storage", DOMAIN, "fabric"))
        self._projects = Path(hass.config.path(DOMAIN))
        # Backups leave it out
        self._cache = Path(hass.config.cache_path(DOMAIN))
        self._process: asyncio.subprocess.Process | None = None
        self._log: deque[str] = deque(maxlen=20)
        self._watchdog: asyncio.Task[None] | None = None
        self._port = 0
        self._token = ""

    async def start(self) -> None:
        """Start the server, and keep it running."""
        try:
            await self._start()
        except (OSError, TimeoutError, RuntimeError) as err:
            await self._end()
            raise ConfigEntryNotReady(
                translation_domain=DOMAIN,
                translation_key="not_started",
                translation_placeholders={"reason": self._reason(err)},
            ) from err
        self._watchdog = self._hass.async_create_background_task(
            self._keep_running(), "matterforge server"
        )

    async def stop(self) -> None:
        """Stop the server. It gives the fabric free, for the next one."""
        if self._watchdog:
            self._watchdog.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await self._watchdog
            self._watchdog = None
        await self._end()

    async def request(
        self, method: str, path: str, query: str, body: bytes
    ) -> tuple[int, str, bytes]:
        """Send a request to the API."""
        url = f"http://127.0.0.1:{self._port}/api/{path}"
        async with self._session.request(
            method,
            f"{url}?{query}" if query else url,
            data=body,
            headers={"Authorization": f"Bearer {self._token}"},
            # Thread devices can take a minute to answer
            timeout=ClientTimeout(total=180),
        ) as response:
            return response.status, response.content_type, await response.read()

    async def json(self, method: str, path: str, body: Any = None) -> Any:
        """Ask the API."""
        content = b"" if body is None else json.dumps(body).encode()
        status, _, answer = await self.request(method, path, "", content)
        value = json.loads(answer)
        if status != HTTPStatus.OK:
            raise ServerError(value["error"])
        return value

    async def file(self, path: str) -> bytes | None:
        """Get a file, or None if there is no such."""
        status, _, answer = await self.request("GET", path, "", b"")
        if status == HTTPStatus.NOT_FOUND:
            return None
        if status != HTTPStatus.OK:
            raise ServerError(json.loads(answer)["error"])
        return answer

    async def _start(self) -> None:
        binary, linker = await self._hass.async_add_executor_job(
            _prepare, self._fabric.parent
        )
        self._port = _free_port()
        self._log.clear()
        self._process = process = await asyncio.create_subprocess_exec(
            binary,
            "serve",
            "--port",
            str(self._port),
            "--fabric-dir",
            self._fabric,
            "--projects",
            self._projects,
            "--cache",
            self._cache,
            "--ld",
            linker,
            "--packages",
            PACKAGES,
            "--sdks",
            SDKS,
            # The fabric is only for boards from before this was here
            "--home-assistant",
            # If Home Assistant is killed, the pipe closes
            "--exit-with-stdin",
            stdin=asyncio.subprocess.PIPE,
            # Has the access token
            stdout=asyncio.subprocess.DEVNULL,
            stderr=asyncio.subprocess.PIPE,
        )
        self._hass.async_create_background_task(
            self._read_log(process), "matterforge server log"
        )
        async with asyncio.timeout(START_TIMEOUT):
            while not await self._answers():
                if process.returncode is not None:
                    raise RuntimeError(f"it ended with code {process.returncode}")
                await asyncio.sleep(0.1)

    async def _answers(self) -> bool:
        token = self._fabric / "serve-token"
        try:
            self._token = (
                await self._hass.async_add_executor_job(token.read_text)
            ).strip()
            status, _, _ = await self.request("GET", "nodes", "", b"")
        except OSError, ClientError:
            return False
        return status == 200

    async def _read_log(self, process: asyncio.subprocess.Process) -> None:
        assert process.stderr
        async for line in process.stderr:
            text = line.decode(errors="replace").rstrip()
            self._log.append(text)
            _LOGGER.debug("%s", text)

    def _reason(self, err: Exception) -> str:
        return " ".join(self._log) or str(err) or type(err).__name__

    async def _keep_running(self) -> None:
        failures = 0
        while True:
            if self._process and self._process.returncode is None:
                started = self._hass.loop.time()
                await self._process.wait()
                _LOGGER.error("The server ended: %s", "\n".join(self._log))
                if self._hass.loop.time() - started > RESTART_DELAYS[-1]:
                    failures = 0
            await asyncio.sleep(RESTART_DELAYS[min(failures, len(RESTART_DELAYS) - 1)])
            failures += 1
            try:
                await self._start()
            except (OSError, TimeoutError, RuntimeError, ConfigEntryError) as err:
                _LOGGER.error("The server did not start: %s", self._reason(err))
                await self._end()

    async def _end(self) -> None:
        process, self._process = self._process, None
        if not process or process.returncode is not None:
            return
        assert process.stdin
        process.stdin.close()
        try:
            async with asyncio.timeout(STOP_TIMEOUT):
                await process.wait()
        except TimeoutError:
            process.kill()
            await process.wait()
