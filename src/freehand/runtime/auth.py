"""Sign in with ChatGPT: OpenAI's documented self-serve flow for open-source, locally run apps.

Docs: developers.openai.com/siwc/token-sharing-open-source (sign-in, token-reference, errors-and-recovery).
The first sign-in registers this app with `client_id=dynamic_agent_client`; OpenAI returns an issued client ID bound to
the user and workspace, which every later sign-in and refresh uses. The access token is a Bearer token for the normal
`api.openai.com/v1/responses` endpoint and draws on the user's ChatGPT plan usage.

Credentials live in $FREEHAND_HOME/auth.json (default ~/.freehand), written atomically with mode 0600. Tokens are never
logged or printed. Standard library only, Python 3.9+.
"""
from __future__ import annotations

import base64
import contextlib
import hashlib
import importlib.util
import json
import os
import secrets
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Callable, Iterator

try:
    import fcntl
except ImportError:  # Windows: refreshes are not serialized across processes
    fcntl = None  # type: ignore[assignment]

AGENT_NAME = "Freehand"
DYNAMIC_CLIENT_ID = "dynamic_agent_client"
RESOURCE = "https://api.openai.com/v1"
PLAN_SCOPE = "chatgpt.tokens.use.direct"
SCOPE = f"openid profile email offline_access resource.invoke {PLAN_SCOPE}"
CALLBACK_PATH = "/auth/callback"
DEFAULT_PORT = 1455
USAGE_URL = "https://chatgpt.com/settings/usage"
REFRESH_MARGIN_S = 300           # refresh this close to expiry so no request starts with a token about to lapse
# Refresh errors after which the token set is unusable: clear it and sign in again with the issued client ID.
TERMINAL_REFRESH_ERRORS = {"invalid_grant", "invalid_refresh_token", "token_expired", "refresh_token_expired",
                           "refresh_token_invalidated", "refresh_token_reused"}

# Claude Pro/Max: Claude Code's public OAuth client. The token draws on the subscription's usage limits, and the API
# only accepts it from a client that presents Claude Code's identity (providers.CLAUDE_CODE_*).
CLAUDE_CLIENT_ID = "9d1c250a-e61b-44d9-88ed-5944d1962f5e"
CLAUDE_SCOPES = ("org:create_api_key", "user:profile", "user:inference", "user:sessions:claude_code",
                 "user:mcp_servers", "user:file_upload")
CLAUDE_CALLBACK_PATH = "/callback"
CLAUDE_PORT = 54545
CLAUDE_REFRESH_MARGIN_S = 300
CLAUDE_CODE_VERSION = "2.1.321"
CLAUDE_CODE_SDK_VERSION = "0.128.0"
CLAUDE_TERMINAL_REFRESH_ERRORS = {"invalid_grant", "invalid_refresh_token", "token_expired",
                                  "refresh_token_expired", "refresh_token_invalidated", "refresh_token_reused"}


class AuthError(Exception):
    """A sign-in or refresh problem; temporary unless it is a NeedLogin."""


class NeedLogin(AuthError):
    """No usable credentials: the user has to run `freehand login`."""


def home() -> Path:
    return Path(os.environ.get("FREEHAND_HOME") or (Path.home() / ".freehand"))


def auth_base() -> str:
    return (os.environ.get("FREEHAND_AUTH_BASE") or "https://auth.openai.com").rstrip("/")


def claude_auth_base() -> str:
    """Where the browser sign-in happens (claude.ai); tests point it at a local server."""
    return (os.environ.get("FREEHAND_CLAUDE_AUTH_BASE") or "https://claude.ai").rstrip("/")


def claude_api_base() -> str:
    """Where tokens are exchanged and refreshed (api.anthropic.com)."""
    return (os.environ.get("FREEHAND_CLAUDE_API_BASE") or "https://api.anthropic.com").rstrip("/")


def b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def jwt_claims(token: str) -> dict[str, Any]:
    try:
        payload = token.split(".")[1]
        return json.loads(base64.urlsafe_b64decode(payload + "=" * (-len(payload) % 4)))
    except Exception as exc:  # noqa: BLE001
        raise AuthError(f"malformed ID token ({exc})") from None


def error_code(body: str) -> str | None:
    try:
        data = json.loads(body)
    except (ValueError, TypeError):
        return None
    if not isinstance(data, dict):
        return None
    err = data.get("error")
    if isinstance(err, dict):
        return err.get("code") or err.get("type")
    return err if isinstance(err, str) else data.get("code")


def post_form(url: str, fields: dict[str, str], timeout: float = 60) -> dict[str, Any]:
    req = urllib.request.Request(url, data=urllib.parse.urlencode(fields).encode(), method="POST", headers={
        "Content-Type": "application/x-www-form-urlencoded", "Accept": "application/json"})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        raw = resp.read()
    return json.loads(raw) if raw.strip() else {}


def post_json(url: str, payload: dict[str, Any], headers: dict[str, str] | None = None,
              timeout: float = 60) -> dict[str, Any]:
    """POST a JSON body; the Claude OAuth endpoints take JSON and answer JSON."""
    req = urllib.request.Request(url, data=json.dumps(payload).encode(), method="POST", headers={
        "Content-Type": "application/json", "Accept": "application/json", **(headers or {})})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        raw = resp.read()
    return json.loads(raw) if raw.strip() else {}


def get_json(url: str, token: str | None = None, timeout: float = 60) -> Any:
    headers = {"Accept": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=timeout) as resp:
        return json.loads(resp.read())


# ----------------------------------------------------------------------------------------------------------------- #
class Store:
    """auth.json: {"active": <subject>, "accounts": {<subject>: record}}, plus a stable per-install host ID."""

    def __init__(self, root: Path | None = None) -> None:
        self.root = Path(root) if root else home()
        self.path = self.root / "auth.json"

    def load(self) -> dict[str, Any]:
        try:
            data = json.loads(self.path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            data = {}
        data.setdefault("active", None)
        data.setdefault("accounts", {})
        return data

    def _write_private(self, path: Path, text: str) -> None:
        self.root.mkdir(parents=True, exist_ok=True, mode=0o700)
        tmp = path.with_name(f".{path.name}.{os.getpid()}.tmp")
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            f.write(text)
            f.flush()
            os.fsync(f.fileno())
        os.replace(tmp, path)
        os.chmod(path, 0o600)

    def save(self, data: dict[str, Any]) -> None:
        self._write_private(self.path, json.dumps(data, indent=1) + "\n")

    def host_id(self) -> str:
        """Opaque, stable, per-install ID (urn:uuid form), created once before the first sign-in."""
        path = self.root / "host_id"
        try:
            value = path.read_text(encoding="utf-8").strip()
            if value.startswith("urn:uuid:"):
                return value
        except FileNotFoundError:
            pass
        value = f"urn:uuid:{uuid.uuid4()}"
        self._write_private(path, value + "\n")
        return value

    def active(self) -> dict[str, Any] | None:
        data = self.load()
        return data["accounts"].get(data["active"]) if data["active"] else None

    def has_login(self) -> bool:
        acct = self.active()
        return bool(acct and acct.get("refresh_token") and acct.get("plan_usage"))

    def api_keys(self) -> dict[str, str]:
        """API keys saved with `freehand login <provider>`, each under the name of the environment variable it
        stands in for (OPENAI_API_KEY, ANTHROPIC_API_KEY, ...)."""
        try:
            keys = self.load().get("api_keys")
        except (OSError, ValueError):
            return {}
        return {k: v for k, v in keys.items() if isinstance(v, str) and v} if isinstance(keys, dict) else {}

    def set_api_key(self, name: str, value: str | None) -> bool:
        """Save a key under *name*, or remove it with None. Returns whether anything changed."""
        with self._locked():
            data = self.load()
            keys = data.get("api_keys") if isinstance(data.get("api_keys"), dict) else {}
            if value is None and name not in keys:
                return False
            if value is None:
                keys.pop(name)
            else:
                keys[name] = value
            data["api_keys"] = keys
            self.save(data)
            return True

    @contextlib.contextmanager
    def _locked(self) -> Iterator[None]:
        """Serialize refreshes across processes: refresh tokens rotate, and a race invalidates one of them."""
        self.root.mkdir(parents=True, exist_ok=True, mode=0o700)
        with open(self.root / "auth.lock", "a") as f:
            if fcntl:
                fcntl.flock(f, fcntl.LOCK_EX)
            try:
                yield
            finally:
                if fcntl:
                    fcntl.flock(f, fcntl.LOCK_UN)

    def access_token(self, force_refresh: bool = False, timeout: float = 60) -> str:
        """A valid access token for the active account, refreshing it when it is near expiry (or when forced)."""
        acct = self.active()
        if not acct or not acct.get("refresh_token"):
            raise NeedLogin("not signed in with ChatGPT; run `freehand login`")
        if not force_refresh and float(acct.get("expires_at") or 0) - REFRESH_MARGIN_S > time.time():
            return acct["access_token"]
        seen = acct.get("access_token")
        with self._locked():
            data = self.load()                       # another process may have refreshed while we waited
            acct = data["accounts"].get(data["active"]) if data["active"] else None
            if not acct or not acct.get("refresh_token"):
                raise NeedLogin("not signed in with ChatGPT; run `freehand login`")
            fresh = float(acct.get("expires_at") or 0) - REFRESH_MARGIN_S > time.time()
            if fresh and (not force_refresh or acct.get("access_token") != seen):
                return acct["access_token"]
            try:
                token = post_form(f"{auth_base()}/api/accounts/oauth/token", {
                    "grant_type": "refresh_token", "client_id": acct["client_id"],
                    "refresh_token": acct["refresh_token"], "resource": RESOURCE},
                    timeout=timeout)                # no scope: keep the grant
            except urllib.error.HTTPError as exc:
                code = error_code(exc.read().decode("utf-8", "replace"))
                if code in TERMINAL_REFRESH_ERRORS:
                    _clear_tokens(acct)
                    self.save(data)
                    raise NeedLogin(f"the ChatGPT sign-in is no longer valid ({code}); run `freehand login`") from None
                raise AuthError(f"token refresh failed (HTTP {exc.code}, {code or 'no error code'})") from None
            except (urllib.error.URLError, TimeoutError, ConnectionError, ValueError) as exc:
                raise AuthError(f"token refresh failed ({exc.__class__.__name__})") from None
            _apply_token_response(acct, token)
            self.save(data)
            return acct["access_token"]

    def claude(self) -> dict[str, Any] | None:
        """The Claude Pro/Max record (top-level "claude"), or None."""
        record = self.load().get("claude")
        return record if isinstance(record, dict) else None

    def has_claude_login(self) -> bool:
        record = self.claude()
        return bool(record and record.get("refresh_token"))

    def set_claude(self, record: dict[str, Any] | None) -> None:
        with self._locked():
            data = self.load()
            if record is None:
                data.pop("claude", None)
            else:
                data["claude"] = record
            self.save(data)

    def claude_access_token(self, force_refresh: bool = False) -> str:
        """A valid Claude access token, refreshed near expiry (or when forced)."""
        record = self.claude()
        if not record or not record.get("refresh_token"):
            raise NeedLogin("not signed in with Claude; run `freehand login claude`")
        if not force_refresh and float(record.get("expires_at") or 0) - CLAUDE_REFRESH_MARGIN_S > time.time():
            return record["access_token"]
        seen = record.get("access_token")
        with self._locked():
            data = self.load()                       # another process may have refreshed while we waited
            record = data.get("claude") if isinstance(data.get("claude"), dict) else None
            if not record or not record.get("refresh_token"):
                raise NeedLogin("not signed in with Claude; run `freehand login claude`")
            fresh = float(record.get("expires_at") or 0) - CLAUDE_REFRESH_MARGIN_S > time.time()
            if fresh and (not force_refresh or record.get("access_token") != seen):
                return record["access_token"]
            try:
                token = post_json(f"{claude_api_base()}/v1/oauth/token", {
                    "grant_type": "refresh_token", "client_id": CLAUDE_CLIENT_ID,
                    "refresh_token": record["refresh_token"]}, headers={
                        "anthropic-beta": "oauth-2025-04-20",
                        "User-Agent": f"anthropic-sdk-typescript/{CLAUDE_CODE_SDK_VERSION} userOAuthProvider"})
            except urllib.error.HTTPError as exc:
                code = error_code(exc.read().decode("utf-8", "replace"))
                if code in CLAUDE_TERMINAL_REFRESH_ERRORS:
                    _clear_claude_tokens(record)
                    self.save(data)
                    raise NeedLogin(f"the Claude sign-in is no longer valid ({code}); "
                                    "run `freehand login claude`") from None
                raise AuthError(f"Claude token refresh failed (HTTP {exc.code}, "
                                f"{code or 'no error code'})") from None
            except (urllib.error.URLError, TimeoutError, ConnectionError, ValueError) as exc:
                raise AuthError(f"Claude token refresh failed ({exc.__class__.__name__})") from None
            _apply_claude_token(record, token)
            self.save(data)
            return record["access_token"]


def _clear_claude_tokens(record: dict[str, Any]) -> None:
    for key in ("access_token", "refresh_token", "expires_at"):
        record.pop(key, None)


def _apply_claude_token(record: dict[str, Any], token: dict[str, Any]) -> None:
    """Update access token, expiry, identity and a rotated refresh token together."""
    if not token.get("access_token") or not token.get("expires_in"):
        raise AuthError("Claude token response is missing access_token or expires_in")
    record.update(access_token=token["access_token"],
                  expires_at=time.time() + float(token["expires_in"]),
                  token_type=token.get("token_type") or "Bearer",
                  saved_at=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()))
    if token.get("refresh_token"):
        record["refresh_token"] = token["refresh_token"]
    account = token.get("account") if isinstance(token.get("account"), dict) else {}
    organization = token.get("organization") if isinstance(token.get("organization"), dict) else {}
    if account.get("uuid"):
        record["account_id"] = account["uuid"]
    if account.get("email_address"):
        record["email"] = account["email_address"]
    if organization.get("uuid"):
        record["org_id"] = organization["uuid"]
    if organization.get("name"):
        record["org_name"] = organization["name"]


def _clear_tokens(acct: dict[str, Any]) -> None:
    for key in ("access_token", "refresh_token", "id_token", "expires_at"):
        acct.pop(key, None)


def _apply_token_response(acct: dict[str, Any], token: dict[str, Any]) -> None:
    """Replace access token, expiry, scopes and (rotated) refresh token together."""
    for field in ("access_token", "refresh_token", "expires_in"):
        if not token.get(field):
            raise AuthError(f"token response is missing {field}")
    scopes = str(token.get("scope") or "").split() or acct.get("scopes") or []
    acct.update(access_token=token["access_token"], refresh_token=token["refresh_token"],
                token_type=token.get("token_type") or "Bearer", expires_at=time.time() + float(token["expires_in"]),
                scopes=scopes, plan_usage=PLAN_SCOPE in scopes, saved_at=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()))
    if token.get("id_token"):
        acct["id_token"] = token["id_token"]


# ----------------------------------------------------------------------------------------------------------------- #
class _Callback:
    """Loopback listener for the browser redirect. It is started before the browser opens."""

    def __init__(self, state: str, port: int, path: str = CALLBACK_PATH, app: str = "ChatGPT",
                 host: str = "127.0.0.1") -> None:
        self.state = state
        self.path = path
        self.app = app
        self.host = host
        self.result: dict[str, str] = {}
        self.done = threading.Event()
        cb = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *a: Any) -> None:
                pass

            def _page(self, status: int, text: str) -> None:
                body = (f"<!doctype html><meta charset=utf-8><title>Freehand</title>"
                        f"<body style='font-family:system-ui;padding:3em'><p>{text}</p></body>").encode()
                self.send_response(status)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                url = urllib.parse.urlsplit(self.path)
                if url.path != cb.path:
                    self._page(404, "Not found.")
                    return
                q = {k: v[0] for k, v in urllib.parse.parse_qs(url.query).items()}
                if q.get("state") != cb.state:              # validate state before anything else
                    self._page(400, "This sign-in link does not match the pending Freehand sign-in.")
                    return
                if q.get("error"):
                    self._page(400, f"{cb.app} was not connected. You can close this window.")
                elif not q.get("code"):
                    self._page(400, "The callback did not contain an authorization code.")
                    q = {"error": "missing_code"}
                else:
                    self._page(200, "Signed in. You can close this window and return to the terminal.")
                cb.result = q
                cb.done.set()

        try:
            self.server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
        except OSError:
            if port == 0:
                raise
            self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)   # only the port may vary
        self.server.daemon_threads = True
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    @property
    def redirect_uri(self) -> str:
        return f"http://{self.host}:{self.port}{self.path}"   # ChatGPT requires 127.0.0.1; Claude Code uses localhost

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()


def check_id_token(id_token: str, client_id: str, nonce: str) -> dict[str, Any]:
    """Validate the ID token's claims. It comes straight from the token endpoint over TLS, which OpenID Connect Core
    (3.1.3.7) accepts in place of checking the signature; the standard library has no RS256 verifier."""
    claims = jwt_claims(id_token)
    aud = claims.get("aud")
    if claims.get("iss") != auth_base():
        raise AuthError("ID token issuer does not match")
    if client_id not in (aud if isinstance(aud, list) else [aud]):
        raise AuthError("ID token audience does not match the issued client ID")
    if float(claims.get("exp") or 0) < time.time() - 60:
        raise AuthError("ID token has expired")
    if claims.get("nonce") != nonce:
        raise AuthError("ID token nonce does not match this sign-in")
    if not claims.get("sub"):
        raise AuthError("ID token has no subject")
    return claims


def login(store: Store, *, new_account: bool = False, port: int = DEFAULT_PORT,
          open_browser: Callable[[str], Any] | None = None, notify: Callable[[str], Any] = print,
          timeout: float = 600) -> tuple[dict[str, Any], bool]:
    """Run the browser sign-in. Returns (account record, first_sign_in)."""
    host_id = store.host_id()
    existing = None if new_account else store.active()
    reauth = bool(existing and existing.get("client_id"))
    client_id = existing["client_id"] if reauth else DYNAMIC_CLIENT_ID
    verifier = b64url(secrets.token_bytes(32))
    state, nonce = secrets.token_urlsafe(32), secrets.token_urlsafe(32)
    cb = _Callback(state, port)
    try:
        params = {"client_id": client_id, "response_type": "code", "redirect_uri": cb.redirect_uri,
                  "scope": SCOPE, "resource": RESOURCE, "state": state, "nonce": nonce,
                  "code_challenge": b64url(hashlib.sha256(verifier.encode()).digest()),
                  "code_challenge_method": "S256", "ext_agent_host_id": host_id}
        if reauth:
            if existing.get("email"):
                params["login_hint"] = existing["email"]
        else:
            params["agent_name_hint"] = AGENT_NAME          # first registration only
        url = f"{auth_base()}/api/accounts/authorize?{urllib.parse.urlencode(params)}"
        notify(f"Continue with ChatGPT in your browser. If it does not open, visit:\n{url}")
        if open_browser is None:
            import webbrowser
            open_browser = webbrowser.open
        open_browser(url)
        if not cb.done.wait(timeout):
            raise AuthError("timed out waiting for the browser sign-in")
        result = cb.result
    finally:
        cb.close()
    if result.get("error"):
        raise AuthError(f"ChatGPT sign-in was not completed ({result['error']})")
    issued = result.get("client_id")
    if reauth:
        if issued and issued != client_id:
            raise AuthError("the callback returned a different client ID than this registration; not saved")
        issued = client_id
    elif not issued or issued == DYNAMIC_CLIENT_ID:
        raise AuthError("registration incomplete: the callback did not contain an issued client ID")
    try:
        token = post_form(f"{auth_base()}/api/accounts/oauth/token", {
            "grant_type": "authorization_code", "client_id": issued, "code": result["code"],
            "code_verifier": verifier, "redirect_uri": cb.redirect_uri, "resource": RESOURCE})
    except urllib.error.HTTPError as exc:
        code = error_code(exc.read().decode("utf-8", "replace"))
        raise AuthError(f"code exchange failed (HTTP {exc.code}, {code or 'no error code'}); run `freehand login` again") from None
    if not token.get("id_token"):
        raise AuthError("token response did not contain an ID token")
    claims = check_id_token(token["id_token"], issued, nonce)
    if reauth and existing.get("subject") and claims["sub"] != existing["subject"]:
        raise AuthError("signed in as a different account; use `freehand login --new-account` to add it")
    data = store.load()
    acct = data["accounts"].get(claims["sub"]) or {}
    first = not acct.get("client_id")
    acct.update(subject=claims["sub"], email=claims.get("email"), issuer=claims.get("iss"),
                client_id=issued, ext_agent_host_id=host_id)
    _apply_token_response(acct, token)
    data["accounts"][claims["sub"]] = acct
    data["active"] = claims["sub"]
    store.save(data)
    return acct, first


def logout(store: Store) -> bool:
    """Revoke the refresh token, then clear the tokens. Keeps the issued client ID and the host ID.
    Returns whether revocation was confirmed."""
    data = store.load()
    acct = data["accounts"].get(data["active"]) if data["active"] else None
    if not acct or not acct.get("refresh_token"):
        return True
    revoked = False
    for attempt in range(3):
        try:
            endpoint = get_json(f"{auth_base()}/.well-known/openid-configuration")["revocation_endpoint"]
            post_form(endpoint, {"token": acct["refresh_token"], "token_type_hint": "refresh_token",
                                 "client_id": acct["client_id"]})
            revoked = True
            break
        except urllib.error.HTTPError as exc:
            if exc.code < 500:
                break
        except (urllib.error.URLError, TimeoutError, ConnectionError, ValueError, KeyError):
            pass
        time.sleep(1.0 * (attempt + 1))
    _clear_tokens(acct)
    store.save(data)
    return revoked


def list_models(token: str, api_base: str = RESOURCE, timeout: float = 5) -> list[dict[str, Any]]:
    """Models this credential may use, in the server's order. Plan sign-in returns {"models": [...]} with slug,
    display_name and visibility (show only "list"); an API key returns the standard {"data": [{"id": ...}]}."""
    data = get_json(f"{api_base.rstrip('/')}/models", token, timeout=timeout)
    if isinstance(data.get("models"), list):
        return [{"slug": m.get("slug"), "name": m.get("display_name") or m.get("slug")}
                for m in data["models"] if m.get("visibility", "list") == "list" and m.get("slug")]
    return [{"slug": m.get("id"), "name": m.get("id")} for m in data.get("data") or [] if m.get("id")]


# ----------------------------------------------------------------------------------------------------------------- #
# Claude Pro/Max: OpenAI's sign-in is one self-serve flow per app; Anthropic's is Claude Code's OAuth client, with
# PKCE and the subscription scopes. Tokens are kept apart from the ChatGPT account under auth.json's "claude".
def claude_login(store: Store, *, port: int = CLAUDE_PORT,
                 open_browser: Callable[[str], Any] | None = None, notify: Callable[[str], Any] = print,
                 timeout: float = 600) -> dict[str, Any]:
    """Run Claude's browser sign-in and save the credential. Returns the saved record."""
    verifier = b64url(secrets.token_bytes(32))
    state = secrets.token_urlsafe(32)
    cb = _Callback(state, port, CLAUDE_CALLBACK_PATH, "Claude", "localhost")
    try:
        params = {"client_id": CLAUDE_CLIENT_ID, "response_type": "code", "redirect_uri": cb.redirect_uri,
                  "scope": " ".join(CLAUDE_SCOPES), "state": state, "code": "true",
                  "code_challenge": b64url(hashlib.sha256(verifier.encode()).digest()),
                  "code_challenge_method": "S256"}
        url = f"{claude_auth_base()}/oauth/authorize?{urllib.parse.urlencode(params)}"
        notify(f"Continue with Claude in your browser. If it does not open, visit:\n{url}")
        if open_browser is None:
            import webbrowser
            open_browser = webbrowser.open
        open_browser(url)
        if not cb.done.wait(timeout):
            raise AuthError("timed out waiting for the Claude browser sign-in")
        result = cb.result
    finally:
        cb.close()
    if result.get("error"):
        raise AuthError(f"Claude sign-in was not completed ({result['error']})")
    if not result.get("code"):
        raise AuthError("the Claude callback did not contain an authorization code")
    try:
        token = post_json(f"{claude_api_base()}/v1/oauth/token", {
            "grant_type": "authorization_code", "code": result["code"], "state": state,
            "client_id": CLAUDE_CLIENT_ID, "redirect_uri": cb.redirect_uri, "code_verifier": verifier})
    except urllib.error.HTTPError as exc:
        code = error_code(exc.read().decode("utf-8", "replace"))
        raise AuthError(f"Claude code exchange failed (HTTP {exc.code}, {code or 'no error code'}); "
                        "run `freehand login claude` again") from None
    except (urllib.error.URLError, TimeoutError, ConnectionError, ValueError) as exc:
        raise AuthError(f"Claude code exchange failed ({exc.__class__.__name__})") from None
    record: dict[str, Any] = {}
    _apply_claude_token(record, token)
    if not record.get("refresh_token"):
        raise AuthError("Claude token response did not contain a refresh token")
    store.set_claude(record)
    return record


def claude_logout(store: Store) -> bool:
    """Forget the Claude credential. Anthropic exposes no token revocation endpoint, so this is local only."""
    had = store.has_claude_login()
    store.set_claude(None)
    return had
# ---- Google Cloud (Vertex AI) -------------------------------------------------------------------------------------- #
# Vertex AI takes no API key: requests carry an access token from the person's Google sign-in (Application Default
# Credentials: `gcloud auth application-default login`, a service account's file, or the metadata server of a Google
# machine). Google's own library reads and refreshes it; it is an optional dependency, imported only here, so that
# this module still imports with nothing but the standard library.
GOOGLE_INSTALL = "Vertex AI needs Google's sign-in library: pip install 'freehand-ai[vertex]'"
GOOGLE_LOGIN = "Not signed in to Google Cloud. Run `gcloud auth application-default login`."
GOOGLE_SCOPES = ("https://www.googleapis.com/auth/cloud-platform",)
_google: dict[str, Any] = {}
_google_lock = threading.Lock()


def google_credentials_file() -> Path | None:
    """Where Application Default Credentials are kept on this machine, when they are; None on a Google machine that
    has only its metadata server."""
    named = os.environ.get("GOOGLE_APPLICATION_CREDENTIALS")
    if named:
        return Path(named).expanduser()
    if os.name == "nt":
        root = Path(os.environ.get("APPDATA") or Path.home() / "AppData" / "Roaming") / "gcloud"
    else:
        root = Path(os.environ.get("CLOUDSDK_CONFIG") or Path.home() / ".config" / "gcloud")
    found = root / "application_default_credentials.json"
    return found if found.is_file() else None


def google_installed() -> bool:
    """Whether Google's sign-in library is there to import (`freehand-ai[vertex]`), without importing it."""
    try:
        return importlib.util.find_spec("google.auth") is not None
    except (ImportError, ValueError):       # no "google" package at all, or one without a spec
        return False


def google_problem() -> str | None:
    """Why there is no Google sign-in to use, in words for the person; None when there seems to be one. Reads files
    only: whether the sign-in still works is learned when a token is asked for."""
    if not google_installed():
        return GOOGLE_INSTALL
    if os.environ.get("GOOGLE_APPLICATION_CREDENTIALS") and not google_credentials_file().is_file():
        return f"GOOGLE_APPLICATION_CREDENTIALS names {google_credentials_file()}, which does not exist."
    return None if google_credentials_file() else GOOGLE_LOGIN


def google_token(force_refresh: bool = False) -> str:
    """An access token from the Google sign-in, refreshed when it is about to expire (they last an hour) or when
    *force_refresh* (the service refused the last one). NeedLogin when there is none to use; AuthError when Google
    could not be reached, which is worth retrying."""
    try:
        import google.auth
        import google.auth.exceptions
        import google.auth.transport.requests
    except ImportError:
        raise NeedLogin(GOOGLE_INSTALL) from None
    with _google_lock:
        try:
            creds = _google.get("credentials")
            if creds is None:
                creds, _ = google.auth.default(scopes=list(GOOGLE_SCOPES))
                _google["credentials"] = creds
            if force_refresh or not creds.valid or not creds.token:
                creds.refresh(google.auth.transport.requests.Request())
        except google.auth.exceptions.DefaultCredentialsError:
            raise NeedLogin(GOOGLE_LOGIN) from None
        except google.auth.exceptions.RefreshError as exc:
            _google.clear()                 # a revoked or expired sign-in: read it again once the person renews it
            raise NeedLogin(f"The Google sign-in could not be refreshed ({exc}). Run "
                            "`gcloud auth application-default login`.") from None
        except google.auth.exceptions.TransportError as exc:
            raise AuthError(f"Google's sign-in service could not be reached: {exc}") from None
        return str(creds.token)
