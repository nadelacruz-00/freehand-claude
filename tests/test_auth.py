"""Sign in with ChatGPT against a fake OpenAI auth server; the browser is simulated by following the redirect."""
from __future__ import annotations

import base64
import hashlib
import json
import stat
import time
import urllib.parse
import urllib.request

import pytest

from fakes import FakeAuth, FakeClaudeAuth, signed_in_store
from freehand.runtime import auth


@pytest.fixture()
def fake_auth(monkeypatch):
    srv = FakeAuth()
    monkeypatch.setenv("FREEHAND_AUTH_BASE", srv.url)
    yield srv
    srv.close()


def browser(srv, *, client_id="oaiapp_test", state=None, seen=None):
    """Plays the user's browser: records the authorize URL, then lands on the redirect URI."""
    def open_browser(url):
        q = {k: v[0] for k, v in urllib.parse.parse_qs(urllib.parse.urlsplit(url).query).items()}
        if seen is not None:
            seen.update(q)
        srv.nonce = q["nonce"]
        params = {"code": "code-1", "state": state or q["state"],
                  "scope": "chatgpt.tokens.use.direct email offline_access openid profile resource.invoke"}
        if client_id:
            params["client_id"] = client_id
        try:
            urllib.request.urlopen(f"{q['redirect_uri']}?{urllib.parse.urlencode(params)}").read()
        except urllib.error.HTTPError:
            pass
    return open_browser


def test_first_sign_in_registers_and_stores_credentials_privately(fake_auth, isolated_home):
    store = auth.Store()
    seen: dict = {}
    acct, first = auth.login(store, port=0, open_browser=browser(fake_auth, seen=seen), notify=lambda s: None)

    assert first and acct["client_id"] == "oaiapp_test" and acct["email"] == "dev@example.com"
    assert acct["plan_usage"] is True and store.has_login()
    assert seen["client_id"] == "dynamic_agent_client" and seen["agent_name_hint"] == "Freehand"
    assert seen["ext_agent_host_id"].startswith("urn:uuid:") and seen["ext_agent_host_id"] == store.host_id()
    assert seen["scope"].split() == ["openid", "profile", "email", "offline_access", "resource.invoke",
                                     "chatgpt.tokens.use.direct"]
    assert seen["resource"] == "https://api.openai.com/v1" and seen["code_challenge_method"] == "S256"
    assert seen["redirect_uri"].startswith("http://127.0.0.1:") and seen["redirect_uri"].endswith("/auth/callback")

    form = fake_auth.forms[0]
    assert form["grant_type"] == "authorization_code" and form["client_id"] == "oaiapp_test"
    assert form["redirect_uri"] == seen["redirect_uri"] and form["resource"] == "https://api.openai.com/v1"
    challenge = base64.urlsafe_b64encode(hashlib.sha256(form["code_verifier"].encode()).digest()).rstrip(b"=").decode()
    assert challenge == seen["code_challenge"]

    assert stat.S_IMODE(store.path.stat().st_mode) == 0o600
    saved = json.loads(store.path.read_text())
    assert saved["active"] == "user-1" and saved["accounts"]["user-1"]["refresh_token"] == "refresh-1"


def test_wrong_state_is_ignored_and_the_real_callback_still_completes(fake_auth):
    store = auth.Store()
    real = browser(fake_auth)

    def open_browser(url):
        browser(fake_auth, state="forged")(url)     # rejected with 400, sign-in keeps waiting
        real(url)
    acct, _ = auth.login(store, port=0, open_browser=open_browser, notify=lambda s: None)
    assert acct["client_id"] == "oaiapp_test" and len(fake_auth.forms) == 1


def test_registration_without_issued_client_id_is_incomplete(fake_auth):
    with pytest.raises(auth.AuthError, match="registration incomplete"):
        auth.login(auth.Store(), port=0, open_browser=browser(fake_auth, client_id=None), notify=lambda s: None)
    assert not fake_auth.forms


def test_later_sign_in_reuses_the_issued_client_id(fake_auth):
    store = auth.Store()
    auth.login(store, port=0, open_browser=browser(fake_auth), notify=lambda s: None)
    auth.logout(store)
    seen: dict = {}
    acct, first = auth.login(store, port=0, open_browser=browser(fake_auth, client_id=None, seen=seen),
                             notify=lambda s: None)
    assert not first and acct["client_id"] == "oaiapp_test"
    assert seen["client_id"] == "oaiapp_test" and "agent_name_hint" not in seen
    assert seen["login_hint"] == "dev@example.com" and seen["ext_agent_host_id"] == store.host_id()


def test_nonce_mismatch_is_rejected(fake_auth, monkeypatch):
    real_post = auth.post_form

    def post_form(url, fields, timeout=60):
        fake_auth.nonce = "another-sign-in"             # the ID token now answers a different sign-in
        return real_post(url, fields, timeout)
    monkeypatch.setattr(auth, "post_form", post_form)
    with pytest.raises(auth.AuthError, match="nonce"):
        auth.login(auth.Store(), port=0, open_browser=browser(fake_auth), notify=lambda s: None)
    assert not auth.Store().active()


def test_grant_without_plan_scope_disables_plan_usage(monkeypatch):
    srv = FakeAuth(scope="openid profile email offline_access")
    monkeypatch.setenv("FREEHAND_AUTH_BASE", srv.url)
    try:
        acct, _ = auth.login(auth.Store(), port=0, open_browser=browser(srv), notify=lambda s: None)
    finally:
        srv.close()
    assert acct["plan_usage"] is False and not auth.Store().has_login()


def test_refresh_rotates_tokens_without_sending_scope(fake_auth, isolated_home):
    signed_in_store(isolated_home, expires_in=10)       # inside the refresh margin
    store = auth.Store()
    assert store.access_token() == "access-1"
    form = fake_auth.forms[0]
    assert form == {"grant_type": "refresh_token", "client_id": "oaiapp_test", "refresh_token": "refresh-0",
                    "resource": "https://api.openai.com/v1"}
    assert store.active()["refresh_token"] == "refresh-1"
    assert store.access_token() == "access-1" and len(fake_auth.forms) == 1      # still valid: no second refresh


def test_terminal_refresh_error_clears_tokens_but_keeps_the_registration(fake_auth, isolated_home):
    signed_in_store(isolated_home, expires_in=10)
    fake_auth.refresh_error = "refresh_token_reused"
    store = auth.Store()
    with pytest.raises(auth.NeedLogin):
        store.access_token()
    acct = store.active()
    assert "refresh_token" not in acct and "access_token" not in acct and acct["client_id"] == "oaiapp_test"


def test_logout_revokes_the_refresh_token(fake_auth, isolated_home):
    signed_in_store(isolated_home)
    store = auth.Store()
    host = store.host_id()
    assert auth.logout(store) is True
    assert fake_auth.revoked == [{"token": "refresh-0", "token_type_hint": "refresh_token", "client_id": "oaiapp_test"}]
    acct = store.active()
    assert "refresh_token" not in acct and acct["client_id"] == "oaiapp_test" and store.host_id() == host


def test_list_models_shows_only_listed_plan_models_and_reads_api_key_lists(fake_auth, monkeypatch):
    assert auth.list_models("t", fake_auth.url + "/v1") == [{"slug": "gpt-6.1-sol", "name": "GPT-6.1 Sol"}]
    monkeypatch.setattr(auth, "get_json",
                        lambda url, token=None, timeout=5: {"data": [{"id": "gpt-x"}, {"object": "model"}]})
    assert auth.list_models("sk-test") == [{"slug": "gpt-x", "name": "gpt-x"}]


def test_a_chatgpt_sign_in_is_never_sent_to_another_address_or_over_a_named_key(monkeypatch):
    from freehand.runtime import agent as agent_mod
    monkeypatch.setattr(auth.Store, "has_login", lambda self: True)
    monkeypatch.setenv("FAKEKEY", "k")
    resp = {"provider": "openai-responses", "auth": "auto"}
    assert agent_mod.plan_signs(resp)                                               # OpenAI's own address
    assert agent_mod.plan_signs({**resp, "api_base": "https://api.openai.com/v1/"})
    assert not agent_mod.plan_signs({**resp, "api_base": "http://127.0.0.1:18990/v1"})   # a gateway, a local server
    assert not agent_mod.plan_signs({**resp, "api_key_env": "FAKEKEY"})                # a key of its own, named
    assert not agent_mod.plan_signs({**resp, "auth": "api_key"})
    assert agent_mod.plan_signs({**resp, "auth": "chatgpt", "api_base": "http://127.0.0.1:1/v1"})   # asked for
    assert not agent_mod.plan_signs({"provider": "anthropic", "auth": "auto"})


@pytest.fixture()
def fake_claude(monkeypatch):
    srv = FakeClaudeAuth()
    monkeypatch.setenv("FREEHAND_CLAUDE_AUTH_BASE", srv.url)
    monkeypatch.setenv("FREEHAND_CLAUDE_API_BASE", srv.url)
    yield srv
    srv.close()


def claude_browser(*, seen=None):
    """Plays the user's browser: records the authorize URL, then lands on the callback with a code."""
    def open_browser(url):
        parts = urllib.parse.urlsplit(url)
        q = {k: v[0] for k, v in urllib.parse.parse_qs(parts.query).items()}
        if seen is not None:
            seen.update(q)
            seen["path"] = parts.path
        params = {"code": "code-1", "state": q["state"]}
        urllib.request.urlopen(f"{q['redirect_uri']}?{urllib.parse.urlencode(params)}").read()
    return open_browser


def test_claude_sign_in_stores_the_subscription_credential_privately(fake_claude, isolated_home):
    store = auth.Store()
    seen: dict = {}
    record = auth.claude_login(store, port=0, open_browser=claude_browser(seen=seen), notify=lambda s: None)

    assert seen["path"] == "/oauth/authorize"
    assert seen["client_id"] == auth.CLAUDE_CLIENT_ID and seen["response_type"] == "code"
    assert seen["code_challenge_method"] == "S256" and seen["code"] == "true"
    assert "user:inference" in seen["scope"].split()
    assert seen["redirect_uri"].startswith("http://localhost:")
    assert seen["redirect_uri"].endswith("/callback")

    form = fake_claude.forms[0]
    assert form["grant_type"] == "authorization_code" and form["code"] == "code-1"
    assert form["state"] == seen["state"] and form["client_id"] == auth.CLAUDE_CLIENT_ID
    assert form["redirect_uri"] == seen["redirect_uri"]
    challenge = base64.urlsafe_b64encode(
        hashlib.sha256(form["code_verifier"].encode()).digest()).rstrip(b"=").decode()
    assert challenge == seen["code_challenge"]

    assert stat.S_IMODE(store.path.stat().st_mode) == 0o600
    assert store.has_claude_login()
    saved = json.loads(store.path.read_text())["claude"]
    assert saved["email"] == "dev@example.com" and saved["account_id"] == "acct-1"
    assert (saved["org_id"], saved["org_name"]) == ("org-1", "Personal")
    assert saved["refresh_token"] == "refresh-1" and record["access_token"] == "access-1"
    assert store.claude_access_token() == "access-1"


def test_claude_refresh_rotates_tokens_with_oauth_identity_headers(fake_claude, isolated_home):
    store = auth.Store()
    store.set_claude({"access_token": "access-0", "refresh_token": "refresh-0",
                      "expires_at": time.time() + 10})
    assert store.claude_access_token() == "access-1"
    assert fake_claude.forms[0] == {"grant_type": "refresh_token", "client_id": auth.CLAUDE_CLIENT_ID,
                                    "refresh_token": "refresh-0"}
    headers = fake_claude.headers[0]
    assert headers["anthropic-beta"] == "oauth-2025-04-20"
    assert "userOAuthProvider" in headers["user-agent"]
    record = store.claude()
    assert record["access_token"] == "access-1" and record["refresh_token"] == "refresh-1"
    assert store.claude_access_token() == "access-1" and len(fake_claude.forms) == 1     # still valid


def test_claude_terminal_refresh_error_clears_the_tokens(fake_claude, isolated_home):
    store = auth.Store()
    store.set_claude({"access_token": "access-0", "refresh_token": "refresh-0",
                      "expires_at": time.time() + 10})
    fake_claude.refresh_error = "invalid_grant"
    with pytest.raises(auth.NeedLogin):
        store.claude_access_token()
    record = store.claude()
    assert "access_token" not in record and "refresh_token" not in record
    assert not store.has_claude_login()


def test_claude_logout_forgets_the_record(isolated_home):
    store = auth.Store()
    assert auth.claude_logout(store) is False
    store.set_claude({"access_token": "access-0", "refresh_token": "refresh-0",
                      "expires_at": time.time() + 3600})
    assert auth.claude_logout(store) is True
    assert store.claude() is None
    assert auth.claude_logout(store) is False


def test_a_claude_sign_in_signs_only_anthropic_at_its_own_address(monkeypatch, isolated_home):
    from freehand.runtime import agent as agent_mod
    monkeypatch.delenv("ANTHROPIC_API_KEY", raising=False)
    monkeypatch.setattr(auth.Store, "has_claude_login", lambda self: True)
    cfg = {"provider": "anthropic", "auth": "auto"}
    assert agent_mod.claude_signs(cfg)
    assert not agent_mod.claude_signs({**cfg, "provider": "openai-responses"})
    assert not agent_mod.claude_signs({**cfg, "api_base": "http://127.0.0.1:18990"})
    assert not agent_mod.claude_signs({**cfg, "auth": "api_key"})
    assert not agent_mod.claude_signs({**cfg, "auth": "none"})
    assert agent_mod.claude_signs({**cfg, "auth": "claude"})                        # asked for
    assert not agent_mod.claude_signs({**cfg, "auth": "claude", "api_base": "http://127.0.0.1:18990"})
    auth.Store().set_api_key("ANTHROPIC_API_KEY", "sk-ant-test")
    assert not agent_mod.claude_signs(cfg)                                          # a key of its own wins
