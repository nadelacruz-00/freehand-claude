"""Claude Pro/Max: the subscription credential's request identity, billing attestation and selection."""
from __future__ import annotations

import argparse
import hashlib

from freehand import session
from freehand.runtime import auth, providers


def test_xxh64_matches_reference_vectors():
    assert providers.xxh64(b"", 0) == 0xEF46DB3751D8E999
    assert providers.xxh64(b"abc", 0) == 0x44BC2CF5AD770999


def test_cch_patches_the_low_twenty_bits_of_the_body_hash():
    body = (b'{"system":[{"type":"text","text":"x-anthropic-billing-header: '
            b'cc_version=2.1.321.abc; cc_entrypoint=cli; cch=00000;"}]}')
    patched = providers.patch_cch(body)
    assert b"cch=dd44e" in patched and b"cch=00000" not in patched
    assert providers.xxh64(body, providers.CCH_SEED) == 18101288109511398478
    assert providers.patch_cch(b"no billing header") == b"no billing header"


def test_oauth_http_client_patches_the_request_it_sends():
    import threading
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    body = (b'{"system":[{"type":"text","text":"x-anthropic-billing-header: '
            b'cc_version=2.1.321.abc; cc_entrypoint=cli; cch=00000;"}]}')
    seen: dict = {}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            seen["body"] = self.rfile.read(int(self.headers["Content-Length"]))
            seen["length"] = self.headers["Content-Length"]
            self.send_response(200)
            self.send_header("Content-Length", "0")
            self.end_headers()

    srv = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    client = providers._oauth_http_client(f"http://127.0.0.1:{srv.server_address[1]}")
    try:
        client.post(f"http://127.0.0.1:{srv.server_address[1]}/v1/messages", content=body,
                    headers={"content-type": "application/json"}).read()
    finally:
        client.close()
        srv.shutdown()
        srv.server_close()
    assert b"cch=dd44e" in seen["body"] and b"cch=00000" not in seen["body"]
    assert int(seen["length"]) == len(seen["body"])


def test_billing_header_and_system_blocks_match_claude_codes_fingerprint():
    text = "012345678901234567890"
    key = "470"                                               # characters 4, 7 and 20
    suffix = hashlib.sha256(f"59cf53e54c78{key}{providers.CLAUDE_CODE_VERSION}".encode()).hexdigest()[:3]
    assert providers._claude_billing_header(text) == (
        f"x-anthropic-billing-header: cc_version={providers.CLAUDE_CODE_VERSION}.{suffix}; "
        "cc_entrypoint=cli; cch=00000;")
    blocks = providers.claude_system("the prompt", [{"role": "user", "content": text}])
    assert [b["text"].splitlines()[0] for b in blocks[1:]] == [providers.CLAUDE_CODE_SYSTEM, "the prompt"]
    assert blocks[1]["cache_control"] == {"type": "ephemeral"}


def test_claude_code_headers_carry_the_subscription_identity():
    headers = providers.claude_code_headers()
    assert headers["x-app"] == "cli"
    assert headers["User-Agent"].startswith("claude-cli/")
    assert "oauth-2025-04-20" in headers["anthropic-beta"].split(",")
    assert "claude-code-20250219" in headers["anthropic-beta"].split(",")
    assert headers["anthropic-dangerous-direct-browser-access"] == "true"


def test_oauth_client_is_bearer_only(monkeypatch):
    import anthropic

    seen: dict = {}
    monkeypatch.setattr(anthropic, "Anthropic", lambda **kwargs: seen.update(kwargs) or object())
    monkeypatch.setattr(providers, "_oauth_http_client", lambda base_url: "client")
    providers.anthropic_client("token", "https://api.anthropic.com", oauth=True)
    assert seen["auth_token"] == "token" and "api_key" not in seen
    assert seen["default_headers"]["x-app"] == "cli" and seen["http_client"] == "client"


def test_oauth_params_use_claude_codes_system_prompt():
    class FakeAgent:
        cfg = {"model": "claude-opus-5-5", "reasoning_effort": "high"}
        prompt = "the harness prompt"
        items = [{"role": "user", "content": "hello there"}]
        tools: list = []

    p = providers.Anthropic()
    assert p.params(FakeAgent())["system"] == "the harness prompt"
    system = p.params(FakeAgent(), oauth=True)["system"]
    assert system[0]["text"].startswith("x-anthropic-billing-header:")
    assert system[1]["text"] == providers.CLAUDE_CODE_SYSTEM
    assert system[2]["text"] == "the harness prompt"


def test_login_claude_makes_the_subscription_the_default(monkeypatch, isolated_home):
    from freehand import cli

    record = {"email": "dev@example.com", "access_token": "a", "refresh_token": "r", "expires_at": 0}
    monkeypatch.setattr(cli.auth, "claude_login", lambda store, **kwargs: record)
    monkeypatch.setattr(cli.auth.Store, "has_login", lambda self: False)
    monkeypatch.setattr(cli.providers, "api_key", lambda name: None)
    monkeypatch.setattr(cli, "remote_sign_in", lambda port: None)
    seen: dict = {}
    monkeypatch.setattr(session, "set_default_provider",
                        lambda name, extra=None: seen.update(provider=name, extra=extra) or [])
    args = argparse.Namespace(service="claude", default=False, no_browser=True, port=None)
    assert cli.cmd_login(args) == 0
    assert seen == {"provider": providers.ANTHROPIC, "extra": {"model": "claude-opus-5-5", "auth": "claude"}}


def test_the_identity_block_leaves_room_in_the_cache_budget():
    messages = [{"role": "user", "content": [{"type": "text", "text": str(i)}]} for i in range(10)]
    assert len(providers.Anthropic.cache_points([2, 4, 6, 8], messages)) == 3
    # the OAuth system prompt carries one cache_control block of its own
    assert len(providers.Anthropic.cache_points([2, 4, 6, 8], messages, reserved=1)) == 2


def test_a_connection_is_ready_with_the_claude_sign_in(isolated_home):
    from freehand import connections

    auth.Store().set_claude({"email": "dev@example.com", "refresh_token": "r", "access_token": "a",
                             "expires_at": 0})
    config = {"provider": providers.ANTHROPIC, "auth": "claude",
              "api_base": providers.get(providers.ANTHROPIC).api_base}
    assert connections.credential(config) == {"source": "sign-in", "variable": "ANTHROPIC_API_KEY",
                                              "ready": True, "saved": False}
    assert not connections.credential({**config, "auth": "api_key"})["ready"]


def test_claude_logout_removes_the_subscription(monkeypatch, isolated_home):
    store = auth.Store()
    store.set_claude({"email": "dev@example.com", "refresh_token": "r"})
    assert store.has_claude_login()
    assert auth.claude_logout(store) is True
    assert not store.has_claude_login() and auth.claude_logout(store) is False
