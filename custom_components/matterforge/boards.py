"""The boards in Home Assistant's own Matter fabric, and updates for them.

The Matter Server of Home Assistant takes an update file, and passes it on to the board over the fabric that it has
anyway. The server of MatterForge only builds.
"""

import asyncio
import base64
from collections import defaultdict
from collections.abc import Iterator
from dataclasses import dataclass
import json
import logging
from typing import TYPE_CHECKING, Any

from aiohttp import ClientError

from homeassistant.config_entries import ConfigEntry
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import device_registry as dr

from .server import Server, ServerError

if TYPE_CHECKING:
    from matter_server.client import MatterClient
    from matter_server.client.models.node import MatterNode

_LOGGER = logging.getLogger(__name__)

MATTER = "matter"
# initiate_ota_upload, in Matter Server 1.4.0
UPLOAD_SCHEMA = 13
# From 1.6.0, which refuses files that it would not pass on
REFUSES_SCHEMA = 15

# Cluster and attribute, on endpoint 0
VENDOR_NAME = (0x28, 1)
VENDOR_ID = (0x28, 2)
PRODUCT_NAME = (0x28, 3)
PRODUCT_ID = (0x28, 4)
NODE_LABEL = (0x28, 5)
SOFTWARE_VERSION = (0x28, 9)
UPDATE_STATE = (0x2A, 2)
UPDATE_PROGRESS = (0x2A, 3)
FABRICS = (0x3E, 1)

# mf_matter_ota.cpp in firmware/core
VENDOR = "MatterForge"

IDLE = 1
DOWNLOADING = 4
# Applying, DelayedOnApply, RollingBack
INSTALLING = (5, 6, 7)

POLL = 1
BUILD_POLL = 0.5
# From the announcement to the download
STARTS_WITHIN = 120
# Idle again, but with the old version: the version may just be late
SETTLES_WITHIN = 10
# Without any news. A board that restarts may take a while to be found again
SILENT_FOR = 300
# The firmware keeps an update on trial for 30 s
TRIAL = 40
RETRY = 5
OFFER_TRIES = 4

TURN_ON = (
    'The Matter Server does not pass on updates for boards like this. Turn on "Enable test-net DCL" in the '
    "configuration of the Matter Server app (without the app: --enable-test-net-dcl), restart it, and try again"
)
VENDORS = {
    0x1349: "Apple Home",
    0x1384: "Apple Keychain",
    0x134B: "Home Assistant",
    0x6006: "Google Home",
    0x1217: "Amazon Alexa",
    0x10E1: "SmartThings",
}


class BoardError(HomeAssistantError):
    """Shown on the page."""


@dataclass
class Push:
    """An update on its way. As `PushStatus` in packages/web/src/ota/fabric.ts."""

    id: int
    state: str = "building"
    detail: int | str | None = None
    sent: int = 0
    whole: int = 0

    @property
    def final(self) -> bool:
        """Whether nothing more happens."""
        return self.state in ("done", "rolledBack", "failed")

    def set(self, state: str, detail: int | str | None = None) -> None:
        """Go on."""
        self.state, self.detail = state, detail

    def as_json(self) -> dict[str, Any]:
        """For the page."""
        return {
            "id": self.id,
            "state": self.state,
            "detail": self.detail,
            "final": self.final,
            "bytes": self.sent,
            "wholeBytes": self.whole,
        }


def _get(node: MatterNode, attribute: tuple[int, int]) -> Any:
    return node.get_attribute_value(0, *attribute)


def _path(attribute: tuple[int, int]) -> str:
    return f"0/{attribute[0]}/{attribute[1]}"


def _matter_errors() -> tuple[type[Exception], ...]:
    """Of a package that is only there with the Matter integration."""
    from matter_server.client.exceptions import (  # noqa: PLC0415
        MatterClientException,
    )
    from matter_server.common.errors import MatterError  # noqa: PLC0415

    return MatterError, MatterClientException


class Boards:
    """Answers what the page asks about boards of Home Assistant. All else is for the server."""

    def __init__(
        self, hass: HomeAssistant, entry: ConfigEntry[Boards], server: Server
    ) -> None:
        """Take a running server."""
        self._hass = hass
        self._entry = entry
        self.server = server
        self._pushes: dict[str, Push] = {}
        self._next_push = 1
        # Of each project, until the files of a build are read: the next build replaces them
        self._building: defaultdict[str, asyncio.Lock] = defaultdict(asyncio.Lock)
        # Of each board. To ask for them takes a while
        self._fabrics: dict[str, list[dict[str, Any]]] = {}
        # Of the fabric that MatterForge had before, if it still has boards
        self._root_key: bytes | None = None

    async def answer(self, method: str, path: str, body: bytes) -> Any:
        """Answer a request, or return None if it is for the server."""
        match [method, *path.split("/")]:
            case ["GET", "nodes"]:
                return await self._list()
            case ["GET", "nodes", board] if board.startswith("ha-"):
                return await self._status(board)
            case ["POST", "projects", project, "build"]:
                options = json.loads(body)
                if isinstance(options.get("node"), str):
                    return await self._update(project, options.pop("node"), options)
                async with self._building[project]:
                    pass
        return None

    def _client(self) -> MatterClient:
        entries = self._hass.config_entries.async_loaded_entries(MATTER)
        if not entries:
            raise BoardError(
                "the Matter integration of Home Assistant is not running. It is needed to update boards"
            )
        return entries[0].runtime_data.adapter.matter_client

    def _nodes(self, client: MatterClient) -> Iterator[tuple[str, MatterNode]]:
        info = client.server_info
        for node in client.get_nodes():
            if info and 0 in node.endpoints and _get(node, VENDOR_NAME) == VENDOR:
                # Node ids start over when the Matter Server is set up again
                fabric = info.compressed_fabric_id
                yield f"ha-{fabric:x}-{node.node_id:x}", node

    def _node(self, client: MatterClient, board: str) -> MatterNode:
        node = dict(self._nodes(client)).get(board)
        if node is None:
            raise BoardError("the board is no longer in Home Assistant")
        return node

    async def _list(self) -> list[dict[str, Any]]:
        """Does not ask the boards: the page calls it every second."""
        ours = await self.server.json("GET", "nodes")
        try:
            nodes = dict(self._nodes(self._client()))
        except BoardError:
            if ours:
                return ours
            raise
        boards = [
            {
                "id": board,
                "version": _get(node, SOFTWARE_VERSION),
                "twin": self._twin(board),
            }
            for board, node in nodes.items()
        ]
        links = await self.server.json("POST", "boards", boards)
        key = links["rootKey"]
        self._root_key = bytes.fromhex(key) if key else None
        names = self._names()
        twins = {board["twin"] for board in boards}
        return [
            {
                "id": board,
                "name": names.get(node.node_id)
                or _get(node, NODE_LABEL)
                or _get(node, PRODUCT_NAME),
                "joined": True,
                "push": push.as_json() if (push := self._pushes.get(board)) else None,
                "project": links["projects"].get(board),
                "homeAssistant": True,
                "twin": self._twin(board),
            }
            for board, node in nodes.items()
        ] + [node for node in ours if node["id"] not in twins]

    def _names(self) -> dict[int, str]:
        """Return what the user calls the devices, by node id."""
        # It needs the packages of the Matter integration
        from homeassistant.components.matter.helpers import (  # noqa: PLC0415
            get_device_id,
        )

        client = self._client()
        assert client.server_info
        nodes = {
            f"deviceid_{get_device_id(client.server_info, node.endpoints[0])}": node
            for _, node in self._nodes(client)
        }
        entry = self._hass.config_entries.async_loaded_entries(MATTER)[0]
        return {
            nodes[value].node_id: name
            for device in dr.async_entries_for_config_entry(
                dr.async_get(self._hass), entry.entry_id
            )
            for domain, value in device.identifiers
            if domain == MATTER
            and value in nodes
            and (name := device.name_by_user or device.name)
        }

    def _twin(self, board: str) -> int | None:
        """Return the number of the board in MatterForge's own fabric, if it joined that before."""
        for fabric in self._fabrics.get(board, ()):
            if self._root_key and base64.b64decode(fabric["1"]) == self._root_key:
                return fabric["4"]
        return None

    async def _status(self, board: str) -> dict[str, Any]:
        client = self._client()
        node = self._node(client, board)
        if not node.available:
            raise BoardError("Home Assistant does not reach the board")
        path = _path(FABRICS)
        try:
            # Not only that of Home Assistant, which is all that it subscribes to
            fabrics = await client.read_attribute(node.node_id, path)
        except _matter_errors() as err:
            raise BoardError(f"the board does not answer: {err}") from err
        self._fabrics[board] = fabrics.get(path) or []
        twin = self._twin(board)
        own = _get(node, (0x3E, 5))
        return {
            "productName": _get(node, PRODUCT_NAME),
            "version": _get(node, SOFTWARE_VERSION),
            "updating": _get(node, UPDATE_STATE) != IDLE,
            "apps": [
                {
                    "vendor": VENDORS.get(fabric["2"]),
                    "vendorId": fabric["2"],
                    "label": fabric["5"],
                    "ours": fabric["254"] == own or fabric["4"] == twin,
                }
                for fabric in self._fabrics[board]
            ],
        }

    async def _update(
        self, project: str, board: str, options: dict[str, Any]
    ) -> dict[str, Any]:
        """Start a build, and send it to the board when it is done, whether the page is still open or not."""
        await self._building[project].acquire()
        try:
            return await self._start(project, board, options)
        except BaseException:
            self._building[project].release()
            raise

    async def _start(
        self, project: str, board: str, options: dict[str, Any]
    ) -> dict[str, Any]:
        client = self._client()
        node = self._node(client, board)
        if not client.server_info or client.server_info.schema_version < UPLOAD_SCHEMA:
            raise BoardError("the Matter Server is too old: update it to 1.4 or newer")
        if not node.available:
            raise BoardError("Home Assistant does not reach the board")
        before = self._pushes.get(board)
        if (before and not before.final) or _get(node, UPDATE_STATE) != IDLE:
            raise BoardError("the board is busy with another update")

        build = await self.server.json("POST", f"projects/{project}/build", options)
        self._pushes[board] = push = Push(self._next_push)
        self._next_push += 1
        self._entry.async_create_background_task(
            self._hass,
            self._deliver(project, build["id"], board, push),
            f"matterforge update of {board}",
        )
        return build

    async def _deliver(self, project: str, build: int, board: str, push: Push) -> None:
        try:
            try:
                version = await self._built(project, build)
                if version is None:
                    # The page has that from the build
                    del self._pushes[board]
                    return
                images = await self._images(project, build, board)
            finally:
                self._building[project].release()
            await self._send(board, push, version, images)
        except (
            BoardError,
            ServerError,
            ClientError,
            TimeoutError,
            *_matter_errors(),
        ) as err:
            push.set("failed", str(err) or type(err).__name__)
        except Exception as err:
            _LOGGER.exception("The update of %s failed", board)
            push.set("failed", repr(err))
        if push.state in ("failed", "rolledBack"):
            _LOGGER.warning("Update of %s: %s %s", board, push.state, push.detail)

    async def _built(self, project: str, build: int) -> int | None:
        """Wait for a build. Returns its version, or None if it failed."""
        while True:
            job = await self.server.json("GET", f"projects/{project}/build")
            if job is None or job["id"] != build:
                raise BoardError("another build came in between")
            if job["finished"]:
                return None if job["error"] else job["version"]
            await asyncio.sleep(BUILD_POLL)

    async def _images(self, project: str, build: int, board: str) -> list[bytes]:
        """Return the update as the board can take it, the smallest first. The last one is whole."""
        node = self._node(self._client(), board)
        running = "-".join(
            str(_get(node, attribute))
            for attribute in (VENDOR_ID, PRODUCT_ID, SOFTWARE_VERSION)
        )
        files = f"projects/{project}/build/{build}/for/{running}"
        whole = await self.server.file(f"{files}/whole")
        if whole is None:
            raise BoardError("the build is gone: try again")
        delta = await self.server.file(f"{files}/delta")
        await self.server.json("POST", f"projects/{project}/flashed", {"build": build})
        return [whole] if delta is None else [delta, whole]

    async def _send(
        self, board: str, push: Push, version: int, images: list[bytes]
    ) -> None:
        push.whole = len(images[-1])
        installed = False
        for image in images:
            push.sent = len(image)
            push.set("waiting")
            installed = await self._install(board, push, version, image)
            # A board sees only at the very end that a small delta is for other firmware, which looks as if the update
            # had run and failed. One that did is not taken again
            if installed:
                break
            _LOGGER.info("%s did not keep an update of %s bytes", board, len(image))
        if installed:
            push.set("checking")
            await asyncio.sleep(TRIAL)
        running_now = await self._running_version(board)
        if running_now == version:
            push.set("done")
        else:
            push.set("rolledBack", running_now)

    async def _install(
        self, board: str, push: Push, version: int, image: bytes
    ) -> bool:
        """Send an image. Returns whether the board runs it then."""
        from matter_server.common.models import EventType  # noqa: PLC0415

        client = self._client()
        node_id = self._node(client, board).node_id
        try:
            await client.upload_ota_file(image)
        except _matter_errors() as err:
            if "test-net" in str(err):
                raise BoardError(TURN_ON) from err
            raise
        for _ in range(OFFER_TRIES):
            if await client.check_node_update(node_id) is not None:
                break
            # It may only just have found the board again
            await asyncio.sleep(RETRY)
        else:
            assert client.server_info
            if client.server_info.schema_version < REFUSES_SCHEMA:
                raise BoardError(TURN_ON)
            raise BoardError(
                "the Matter Server has no connection to the board: try again"
            )
        # A delta can come and go between two looks
        states: set[int] = set()
        unsubscribe = client.subscribe_events(
            lambda _, state: states.add(state),
            EventType.ATTRIBUTE_UPDATED,
            node_id,
            _path(UPDATE_STATE),
        )
        try:
            await client.update_node(node_id, version)
            return await self._follow(board, push, version, states)
        finally:
            unsubscribe()

    async def _follow(
        self, board: str, push: Push, version: int, states: set[int]
    ) -> bool:
        """Follow what Home Assistant hears from the board."""
        last: object = None
        since = self._hass.loop.time()
        while True:
            node = self._node(self._client(), board)
            state = _get(node, UPDATE_STATE)
            progress = _get(node, UPDATE_PROGRESS)
            if _get(node, SOFTWARE_VERSION) == version:
                return True
            if state == DOWNLOADING:
                push.set("downloading", progress if isinstance(progress, int) else 0)
            elif state in INSTALLING:
                push.set("installing")

            news = (state, progress, node.available)
            if news != last:
                last, since = news, self._hass.loop.time()
            quiet = self._hass.loop.time() - since
            started = not states.isdisjoint((DOWNLOADING, *INSTALLING))
            if started and state == IDLE and node.available and quiet > SETTLES_WITHIN:
                return False
            if not started and quiet > STARTS_WITHIN:
                if push.sent < push.whole:
                    return False
                raise BoardError(
                    "the board was told about the update, but did not fetch it"
                )
            if quiet > SILENT_FOR:
                raise BoardError("the board went silent during the update")
            await asyncio.sleep(POLL)

    async def _running_version(self, board: str) -> int:
        """Ask the board, which may be restarting."""
        path = _path(SOFTWARE_VERSION)
        until = self._hass.loop.time() + SILENT_FOR
        while True:
            client = self._client()
            try:
                answer = await client.read_attribute(
                    self._node(client, board).node_id, path
                )
                if path in answer:
                    return answer[path]
                problem = "no version"
            except _matter_errors() as err:
                problem = str(err)
            if self._hass.loop.time() > until:
                raise BoardError(
                    f"the board got the update, but did not come back: {problem}"
                )
            await asyncio.sleep(RETRY)
