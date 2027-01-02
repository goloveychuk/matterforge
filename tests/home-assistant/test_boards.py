"""Updates through the Matter Server, which is faked here, as is the server that builds.

uv run --no-project --python 3.14 --with-requirements tests/home-assistant/requirements.txt pytest tests/home-assistant
"""

import asyncio
import base64
from collections.abc import Callable
from datetime import UTC, datetime
import json
from types import SimpleNamespace
from typing import Any

from matter_server.client.models.node import MatterNode
from matter_server.common.errors import MatterError
from matter_server.common.models import EventType, MatterNodeData
import pytest
from pytest_homeassistant_custom_component.common import MockConfigEntry

from custom_components.matterforge import boards
from custom_components.matterforge.boards import BoardError, Boards
from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant
from homeassistant.helpers import device_registry as dr

BOARD = "ha-abc-5"
OLD, NEW = 100, 200
STATE, PROGRESS, VERSION = "0/42/2", "0/42/3", "0/40/9"
DELTA, WHOLE = b"delta", b"the whole update"


def make_node(node_id: int, vendor: str = "MatterForge") -> MatterNode:
    attributes = {
        "0/29/0": [{"0": 22, "1": 1}],
        "0/40/1": vendor,
        "0/40/2": 0xFFF1,
        "0/40/3": "Desk Lamp",
        "0/40/4": 0x8000,
        "0/40/5": "",
        VERSION: OLD,
        "0/42/1": True,
        STATE: 1,
        PROGRESS: None,
        "0/62/5": 1,
    }
    now = datetime.now(UTC)
    return MatterNode(MatterNodeData(node_id, now, now, 1, True, False, attributes))


class MatterServer:
    """The client of it, with one board. `install` is what the board does with an image."""

    def __init__(self) -> None:
        self.server_info = SimpleNamespace(
            fabric_id=1, compressed_fabric_id=0xABC, schema_version=15
        )
        self.node = make_node(5)
        self.nodes = [self.node, make_node(6, "Other")]
        self.uploaded: list[bytes] = []
        self.subscribed: dict[str, Callable[[EventType, Any], None]] = {}
        self.version = OLD
        self.offers = True
        self.fabrics: list[dict[str, Any]] = []
        self.install: Callable[[bytes], Any] = self.accept

    def get_nodes(self) -> list[MatterNode]:
        return self.nodes

    async def upload_ota_file(self, image: bytes) -> None:
        self.uploaded.append(image)

    async def check_node_update(self, node_id: int) -> object | None:
        return object() if self.offers else None

    async def update_node(self, node_id: int, version: int) -> None:
        assert (node_id, version) == (5, NEW)
        self._board = asyncio.create_task(self.install(self.uploaded[-1]))

    async def read_attribute(self, node_id: int, path: str) -> dict[str, Any]:
        if not self.node.available:
            raise MatterError("no answer")
        return {path: self.version if path == VERSION else self.fabrics}

    def subscribe_events(self, callback, event, node_id, path) -> Callable[[], None]:
        assert (event, node_id) == (EventType.ATTRIBUTE_UPDATED, 5)
        self.subscribed[path] = callback
        return lambda: self.subscribed.pop(path)

    def report(self, path: str, value: Any) -> None:
        self.node.update_attribute(path, value)
        if callback := self.subscribed.get(path):
            callback(EventType.ATTRIBUTE_UPDATED, value)

    async def show(self, **attributes: Any) -> None:
        for path, value in attributes.items():
            path = {"state": STATE, "progress": PROGRESS, "version": VERSION}[path]
            self.report(path, value)
        await asyncio.sleep(0.03)

    async def accept(self, image: bytes) -> None:
        await self.show(state=4, progress=50)
        await self.show(state=5, progress=None)
        self.node.node_data.available = False
        self.version = NEW
        await asyncio.sleep(0.03)
        self.node.node_data.available = True
        await self.show(state=1, version=NEW)

    async def refuse(self, image: bytes) -> None:
        await self.show(state=4, progress=10)
        await self.show(state=1, progress=None)


class Builder:
    """`matterforge serve`."""

    def __init__(self) -> None:
        self.delta: bytes | None = DELTA
        self.error: str | None = None
        self.looks_left = 0
        self.sent: dict[str, Any] = {}
        self.ours: list[dict[str, Any]] = []
        self.root_key: str | None = None

    async def json(self, method: str, path: str, body: Any = None) -> Any:
        self.sent[f"{method} {path}"] = body
        match method, path:
            case "GET", "nodes":
                return self.ours
            case "POST", "boards":
                projects = {board["id"]: "lamp" for board in body}
                return {"projects": projects, "rootKey": self.root_key}
            case "POST", "projects/lamp/build":
                self.looks_left = 2
                return {"id": 3}
            case "GET", "projects/lamp/build" if self.looks_left:
                self.looks_left -= 1
                return {"id": 3, "finished": False}
            case "GET", "projects/lamp/build":
                return {"id": 3, "finished": True, "error": self.error, "version": NEW}
            case "POST", "projects/lamp/flashed":
                return {}
        raise AssertionError(path)

    async def file(self, path: str) -> bytes | None:
        prefix = f"projects/lamp/build/3/for/{0xFFF1}-{0x8000}-{OLD}/"
        return {f"{prefix}delta": self.delta, f"{prefix}whole": WHOLE}[path]


@pytest.fixture
def quick(monkeypatch: pytest.MonkeyPatch) -> None:
    for name, seconds in {
        "POLL": 0.005,
        "BUILD_POLL": 0.005,
        "STARTS_WITHIN": 0.2,
        "SETTLES_WITHIN": 0.05,
        "SILENT_FOR": 0.3,
        "TRIAL": 0.05,
        "RETRY": 0.005,
    }.items():
        monkeypatch.setattr(boards, name, seconds)


@pytest.fixture
def matter(hass: HomeAssistant) -> MatterServer:
    client = MatterServer()
    entry = MockConfigEntry(domain="matter", state=ConfigEntryState.LOADED)
    entry.runtime_data = SimpleNamespace(adapter=SimpleNamespace(matter_client=client))
    entry.add_to_hass(hass)
    return client


@pytest.fixture
def builder() -> Builder:
    return Builder()


@pytest.fixture
def page(hass: HomeAssistant, builder: Builder, quick: None) -> Boards:
    entry = MockConfigEntry(domain="matterforge")
    entry.add_to_hass(hass)
    return Boards(hass, entry, builder)


async def update(page: Boards) -> dict[str, Any]:
    """Return how it ended."""
    body = json.dumps({"debug": False, "node": BOARD}).encode()
    assert await page.answer("POST", "projects/lamp/build", body) == {"id": 3}
    async with asyncio.timeout(5):
        while True:
            (board, *_) = await page.answer("GET", "nodes", b"")
            if not board["push"] or board["push"]["final"]:
                return board
            await asyncio.sleep(0.01)


async def test_a_board_gets_a_delta(
    page: Boards, matter: MatterServer, builder: Builder
) -> None:
    board = await update(page)
    push = board["push"]
    assert (push["state"], push["bytes"], push["wholeBytes"]) == (
        "done",
        len(DELTA),
        len(WHOLE),
    )
    assert matter.uploaded == [DELTA]
    # The server would take it for a board of its own
    assert builder.sent["POST projects/lamp/build"] == {"debug": False}
    assert builder.sent["POST projects/lamp/flashed"] == {"build": 3}


async def test_a_refused_delta_is_sent_whole(
    page: Boards, matter: MatterServer
) -> None:
    async def only_whole(image: bytes) -> None:
        await (matter.accept if image == WHOLE else matter.refuse)(image)

    matter.install = only_whole
    assert (await update(page))["push"]["state"] == "done"
    assert matter.uploaded == [DELTA, WHOLE]


async def test_a_delta_that_is_refused_at_the_very_end_is_sent_whole(
    page: Boards, matter: MatterServer
) -> None:
    async def late(image: bytes) -> None:
        if image == WHOLE:
            await matter.accept(image)
        else:
            await matter.show(state=4)
            await matter.show(state=5)
            await matter.show(state=1)

    matter.install = late
    assert (await update(page))["push"]["state"] == "done"
    assert matter.uploaded == [DELTA, WHOLE]


async def test_a_refusal_between_two_looks_is_noticed(
    page: Boards, matter: MatterServer, monkeypatch: pytest.MonkeyPatch
) -> None:
    async def at_once(_: bytes) -> None:
        for state in (4, 1):
            matter.report(STATE, state)

    monkeypatch.setattr(boards, "STARTS_WITHIN", 60)
    matter.install = at_once
    assert (await update(page))["push"]["state"] == "rolledBack"


async def test_what_ran_and_went_back_is_told(
    page: Boards, matter: MatterServer
) -> None:
    async def crash(_: bytes) -> None:
        await matter.show(state=4)
        await matter.show(state=5)
        await matter.show(state=1)

    matter.install = crash
    push = (await update(page))["push"]
    assert (push["state"], push["detail"]) == ("rolledBack", OLD)


async def test_going_back_during_the_trial_is_noticed(
    page: Boards, matter: MatterServer
) -> None:
    async def late_crash(image: bytes) -> None:
        await matter.accept(image)
        matter.version = OLD

    matter.install = late_crash
    push = (await update(page))["push"]
    assert (push["state"], push["detail"]) == ("rolledBack", OLD)


async def test_a_board_that_never_asks_or_never_returns_fails(
    page: Boards, matter: MatterServer, builder: Builder
) -> None:
    async def ignore(_: bytes) -> None:
        pass

    matter.install = ignore
    push = (await update(page))["push"]
    assert push["state"] == "failed" and "did not fetch it" in push["detail"]
    assert matter.uploaded == [DELTA, WHOLE]

    async def vanish(_: bytes) -> None:
        await matter.show(state=5)
        matter.node.node_data.available = False

    matter.install = vanish
    push = (await update(page))["push"]
    assert push["state"] == "failed" and "went silent" in push["detail"]


async def test_it_says_which_option_of_the_matter_server_is_missing(
    page: Boards, matter: MatterServer, monkeypatch: pytest.MonkeyPatch
) -> None:
    async def no(_: bytes) -> None:
        raise MatterError("requires the server option --enable-test-net-dcl, without")

    monkeypatch.setattr(matter, "upload_ota_file", no)
    assert "Enable test-net DCL" in (await update(page))["push"]["detail"]

    # Before 1.6.0
    monkeypatch.undo()
    matter.offers, matter.server_info.schema_version = False, 14
    monkeypatch.setattr(boards, "RETRY", 0)
    assert "Enable test-net DCL" in (await update(page))["push"]["detail"]

    matter.server_info.schema_version = 12
    with pytest.raises(BoardError, match="too old"):
        await update(page)


async def test_the_next_build_waits_until_the_files_of_this_one_are_read(
    page: Boards, matter: MatterServer, builder: Builder
) -> None:
    body = json.dumps({"node": BOARD}).encode()
    await page.answer("POST", "projects/lamp/build", body)
    assert "POST projects/lamp/flashed" not in builder.sent
    # The server does it
    async with asyncio.timeout(5):
        assert await page.answer("POST", "projects/lamp/build", b"{}") is None
    assert "POST projects/lamp/flashed" in builder.sent

    async with asyncio.timeout(5):
        while not (await page.answer("GET", "nodes", b""))[0]["push"]["final"]:
            await asyncio.sleep(0.01)

    # Also after one that failed
    builder.error = "ld: no"
    await update(page)
    async with asyncio.timeout(5):
        assert await page.answer("POST", "projects/lamp/build", b"{}") is None


async def test_a_failed_build_leaves_no_update(
    page: Boards, matter: MatterServer, builder: Builder
) -> None:
    builder.error = "ld: no"
    assert (await update(page))["push"] is None
    assert not matter.uploaded


async def test_boards_are_listed_once_with_the_name_of_the_user(
    hass: HomeAssistant, page: Boards, matter: MatterServer, builder: Builder
) -> None:
    key = bytes(range(65))
    builder.root_key = key.hex()
    builder.ours = [{"id": 2, "name": "Desk Lamp"}, {"id": 3, "name": "Fan"}]
    fabric = {"1": "", "2": 0x134B, "3": 1, "4": 5, "5": "Home", "254": 1}
    encoded = base64.b64encode(key).decode()
    matter.fabrics = [
        fabric,
        {**fabric, "1": encoded, "2": 0xFFF1, "4": 2, "254": 2},
        # Another one with the vendor for tests
        {**fabric, "2": 0xFFF1, "4": 3, "254": 3},
    ]
    entry = hass.config_entries.async_entries("matter")[0]
    device = dr.async_get(hass).async_get_or_create(
        config_entry_id=entry.entry_id,
        identifiers={
            ("matter", "deviceid_0000000000000ABC-0000000000000005-MatterNodeDevice")
        },
        name="Desk Lamp",
    )
    dr.async_get(hass).async_update_device(device.id, name_by_user="Bedroom")

    nodes = await page.answer("GET", "nodes", b"")
    assert [(n["id"], n["name"]) for n in nodes[:1]] == [(BOARD, "Bedroom")]
    status = await page.answer("GET", f"nodes/{BOARD}", b"")
    assert [app["ours"] for app in status["apps"]] == [True, True, False]
    nodes = await page.answer("GET", "nodes", b"")
    assert [n["id"] for n in nodes] == [BOARD, 3]
    assert (nodes[0]["twin"], nodes[0]["project"]) == (2, "lamp")


async def test_without_matter_boards_from_before_are_still_there(
    page: Boards, builder: Builder
) -> None:
    with pytest.raises(BoardError, match="Matter integration"):
        await page.answer("GET", "nodes", b"")
    builder.ours = [{"id": 2, "name": "Desk Lamp"}]
    assert await page.answer("GET", "nodes", b"") == builder.ours
    # All else is for the server
    assert await page.answer("GET", "nodes/2", b"") is None
    assert await page.answer("POST", "projects/lamp/build", b'{"node": 2}') is None
