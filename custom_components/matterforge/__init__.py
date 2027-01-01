"""MatterForge: edit, build and update ESP32 Matter devices from Home Assistant."""

import hashlib
from http import HTTPStatus
import logging

from aiohttp import ClientError, web

from homeassistant.components import frontend, panel_custom
from homeassistant.components.http import (
    KEY_HASS,
    KEY_HASS_USER,
    HomeAssistantView,
    StaticPathConfig,
)
from homeassistant.config_entries import ConfigEntry
from homeassistant.const import EVENT_HOMEASSISTANT_STOP
from homeassistant.core import Event, HomeAssistant
from homeassistant.helpers import config_validation as cv
from homeassistant.helpers.aiohttp_client import async_get_clientsession
from homeassistant.helpers.typing import ConfigType

from .const import DOMAIN, STATIC_URL, WWW
from .sdks import Sdk, SdkView, load_sdks
from .server import Server

_LOGGER = logging.getLogger(__name__)

CONFIG_SCHEMA = cv.config_entry_only_config_schema(DOMAIN)

type MatterForgeConfigEntry = ConfigEntry[Server]


async def async_setup(hass: HomeAssistant, config: ConfigType) -> bool:
    """Register what cannot be removed again."""

    def look() -> tuple[str, str, dict[str, Sdk]]:
        app = next((path.name for path in WWW.glob("app-*")), None)
        if app is None:
            raise FileNotFoundError(WWW / "app-*")
        panel = hashlib.sha256((WWW / "panel.js").read_bytes()).hexdigest()
        return app, f"{app}-{panel[:8]}", load_sdks()

    try:
        app, version, sdks = await hass.async_add_executor_job(look)
    except OSError as err:
        _LOGGER.error("Files are missing, install the release: %s", err)
        return False
    # Before the static path, which it is below
    hass.http.register_view(SdkView(hass, sdks))
    await hass.http.async_register_static_paths(
        [
            # Its name changes with its content
            StaticPathConfig(f"{STATIC_URL}/{app}", str(WWW / app), True),
            StaticPathConfig(STATIC_URL, str(WWW), False),
        ]
    )
    hass.data[DOMAIN] = version
    hass.http.register_view(ApiView)
    return True


async def async_setup_entry(hass: HomeAssistant, entry: MatterForgeConfigEntry) -> bool:
    """Start the server and show the panel."""
    server = Server(hass, async_get_clientsession(hass))
    await server.start()
    entry.runtime_data = server

    async def stop(_: Event) -> None:
        await server.stop()

    entry.async_on_unload(hass.bus.async_listen_once(EVENT_HOMEASSISTANT_STOP, stop))

    version = hass.data[DOMAIN]
    await panel_custom.async_register_panel(
        hass,
        frontend_url_path=DOMAIN,
        webcomponent_name="matterforge-panel",
        sidebar_title="MatterForge",
        sidebar_icon="mdi:chip",
        module_url=f"{STATIC_URL}/panel.js?{version}",
        config={"page": f"{STATIC_URL}/index.html?{version}"},
        require_admin=True,
        config_panel_domain=DOMAIN,
    )
    return True


async def async_unload_entry(
    hass: HomeAssistant, entry: MatterForgeConfigEntry
) -> bool:
    """Remove the panel and stop the server."""
    frontend.async_remove_panel(hass, DOMAIN)
    await entry.runtime_data.stop()
    return True


class ApiView(HomeAssistantView):
    """Passes requests of administrators on to the server."""

    url = "/api/matterforge/{path:.+}"
    name = "api:matterforge"

    async def _handle(self, request: web.Request, path: str) -> web.Response:
        if not request[KEY_HASS_USER].is_admin:
            # Not Unauthorized, which counts as a failed login
            return self.json(
                {"error": "Only administrators can use MatterForge"},
                HTTPStatus.FORBIDDEN,
            )
        entries = request.app[KEY_HASS].config_entries.async_loaded_entries(DOMAIN)
        if not entries:
            return self.json(
                {"error": "MatterForge is not running"}, HTTPStatus.SERVICE_UNAVAILABLE
            )
        server: Server = entries[0].runtime_data
        try:
            status, content_type, body = await server.request(
                request.method, path, request.query_string, await request.read()
            )
        except (ClientError, TimeoutError) as err:
            return self.json(
                {"error": f"The server does not answer: {err}"}, HTTPStatus.BAD_GATEWAY
            )
        return web.Response(status=status, content_type=content_type, body=body)

    get = post = put = delete = _handle
