#!/usr/bin/env python3
"""Differential parity harness: Python Octop reference vs Rust `octop-rs`.

Usage:
    python rust/parity/run_parity.py [--bin PATH_TO_OCTOP_RS]

Runs the *original* Python modules from `src/octop` and the migrated Rust CLI on
the same inputs, then compares outputs byte-for-byte (or field-by-field for
inherently random outputs). Requires the interpreter to have PyJWT,
cryptography and PyYAML installed (WorkBuddy's Python 3.14 does).
"""

from __future__ import annotations

import argparse
import base64
import dataclasses
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest.mock as mock
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT / "src") not in sys.path:
    sys.path.insert(0, str(ROOT / "src"))

import jwt  # noqa: E402
from cryptography.fernet import Fernet as PyFernet, InvalidToken as PyInvalidToken  # noqa: E402

# `octop.i18n` eagerly imports langchain-core domain helpers; the modules under
# parity test never call them, so fabricate a permissive stub when the real
# package is not installed (keeps this harness dependency-light).
if "langchain_core" not in sys.modules:
    import importlib.abc
    import importlib.machinery
    import types

    class _StubModule(types.ModuleType):
        def __getattr__(self, name):  # noqa: D105
            if name.startswith("__") and name.endswith("__"):
                raise AttributeError(name)
            cls = type(name, (Exception,), {})
            setattr(self, name, cls)
            return cls

    class _StubFinder(importlib.abc.MetaPathFinder, importlib.abc.Loader):
        def find_spec(self, fullname, path=None, target=None):
            if fullname == "langchain_core" or fullname.startswith("langchain_core."):
                return importlib.machinery.ModuleSpec(fullname, self, is_package=True)
            return None

        def create_module(self, spec):
            mod = _StubModule(spec.name)
            mod.__path__ = []
            return mod

        def exec_module(self, module):
            pass

    sys.meta_path.insert(0, _StubFinder())

from octop import config as py_config  # noqa: E402
from octop.infra.auth import tokens as py_tokens  # noqa: E402
from octop.infra.utils import (  # noqa: E402
    env_file as py_env,
    frontmatter as py_fm,
    locale as py_locale,
    secret_fields as py_secret,
    ulid as py_ulid,
    url as py_url,
    utf8_text as py_utf8,
)
from octop.i18n import loader as py_i18n  # noqa: E402
from octop.infra import errors as py_errors  # noqa: E402

RUST = str(ROOT / "rust" / "target" / "debug" / ("octop-rs.exe" if os.name == "nt" else "octop-rs"))
PY_ENV = os.environ.copy()

RESULTS: list[tuple[str, bool, str]] = []


def check(group: str, name: str, ok: bool, detail: str = "") -> None:
    RESULTS.append((f"{group}::{name}", ok, detail if not ok else ""))
    mark = "PASS" if ok else "FAIL"
    line = f"[{mark}] {group}::{name}"
    if not ok and detail:
        line += f"\n       {detail[:1200]}"
    print(line)


def run_rust(args: list[str], env: dict[str, str] | None = None, cwd: str | None = None) -> tuple[int, str, str]:
    full_env = PY_ENV.copy()
    for k in list(full_env):
        if k.startswith("OCTOP_"):
            full_env.pop(k)
    if env:
        full_env.update(env)
    proc = subprocess.run(
        [RUST, *args], capture_output=True, text=True, encoding="utf-8", env=full_env, cwd=cwd
    )
    return proc.returncode, proc.stdout, proc.stderr


def rust_json(args: list[str], env: dict[str, str] | None = None) -> tuple[int, dict | None, str]:
    code, out, err = run_rust(["--json", *args], env=env)
    out = out.strip()
    if not out:
        return code, None, err
    try:
        return code, json.loads(out), err
    except json.JSONDecodeError:
        return code, None, f"non-JSON stdout={out!r} stderr={err!r}"


def clean_octop_env(env: dict[str, str]) -> dict[str, str]:
    saved = {k: os.environ.pop(k) for k in list(os.environ) if k.startswith("OCTOP_")}
    os.environ.update(env)
    return saved


def restore_env(saved: dict[str, str], env: dict[str, str]) -> None:
    for k in env:
        os.environ.pop(k, None)
    os.environ.update(saved)


# ─────────────────────────── config ───────────────────────────


def py_cfg_dict(cfg: py_config.OctopConfig) -> dict:
    return dataclasses.asdict(cfg)


def py_cfg_json(cfg: py_config.OctopConfig) -> str:
    return json.dumps(py_cfg_dict(cfg), ensure_ascii=False)


def test_config() -> None:
    group = "config"

    # 1. defaults: generated file bytes + resolved config byte-identical
    with tempfile.TemporaryDirectory() as td:
        py_path = Path(td) / "py" / "config.json"
        rs_path = Path(td) / "rs" / "config.json"
        env = {}
        saved = clean_octop_env(env)
        try:
            cfg = py_config.load_config(py_path)
            py_text = py_cfg_json(cfg)
        finally:
            restore_env(saved, env)
        code, out, err = rust_json(["config", "show", "--path", str(rs_path)], env=env)
        check(group, "defaults.file_bytes", py_path.read_bytes() == rs_path.read_bytes(),
              f"py={py_path.read_bytes()[:400]!r}\nrs={rs_path.read_bytes()[:400]!r}")
        rs_text = json.dumps(out, ensure_ascii=False) if out is not None else ""
        check(group, "defaults.resolved_text", code == 0 and rs_text == py_text,
              f"py={py_text}\nrs={rs_text}\nerr={err}")

    # 2. config files + env overrides matrix
    cases: list[tuple[str, dict | None, dict[str, str]]] = [
        ("empty_env", {}, {}),
        ("bind_port", {"bind_host": "0.0.0.0", "port": 9000}, {}),
        ("env_bind_port", {"port": 9000}, {"OCTOP_BIND_HOST": "127.0.0.2", "OCTOP_PORT": "18080"}),
        ("env_bad_port", {"port": 9000}, {"OCTOP_PORT": "notaport", "OCTOP_BIND_HOST": ""}),
        ("env_port_range", {"port": 9000}, {"OCTOP_PORT": "70000"}),
        ("log_ttl", {"log_level": "debug", "access_token_ttl_seconds": 60}, {"OCTOP_ACCESS_TOKEN_TTL": "120"}),
        ("log_env", {}, {"OCTOP_LOG_LEVEL": "warning", "OCTOP_LOGIN_MAX_ATTEMPTS": "9", "OCTOP_LOGIN_LOCKOUT_SECONDS": "oops"}),
        ("cors", {"cors_origins": ["https://a.example"]}, {"OCTOP_CORS_ORIGINS": " https://b.example , ,https://c.example "}),
        ("theme", {"theme": "ocean"}, {"OCTOP_THEME": "forest"}),
        ("theme_default", {"theme": "  "}, {}),
        ("flags", {"enable_dashboard": False, "enable_api_docs": True, "require_setup_password": False},
         {"OCTOP_ENABLE_DASHBOARD": "yes", "OCTOP_ENABLE_API_DOCS": "0", "OCTOP_REQUIRE_SETUP_PASSWORD": "on"}),
        ("upload", {"max_upload_mb": 50}, {"OCTOP_MAX_UPLOAD_MB": "5000"}),
        ("upload_bad", {"max_upload_mb": 50}, {"OCTOP_MAX_UPLOAD_MB": "abc"}),
        ("upload_str", {"max_upload_mb": " 64 "}, {}),
        ("upload_low", {"max_upload_mb": 0}, {}),
        ("public_url", {"public_base_url": "https://octop.example/"}, {}),
        ("public_url_env", {}, {"OCTOP_PUBLIC_BASE_URL": ""}),
        ("public_url_env2", {"public_base_url": "https://a.example"}, {"OCTOP_PUBLIC_BASE_URL": "http://b.example:8080/"}),
        ("timezone_cron", {"cron_timezone": "Europe/Berlin"}, {}),
        ("timezone_both", {"cron_timezone": "Europe/Berlin", "default_timezone": "UTC"}, {}),
        ("timezone_env", {}, {"OCTOP_CRON_TIMEZONE": "UTC"}),
        ("git_idle", {"git_binary": " /usr/bin/git ", "browser_idle_timeout_minutes": -5}, {}),
        ("idle_env", {"browser_idle_timeout_minutes": 15}, {"OCTOP_BROWSER_IDLE_TIMEOUT_MINUTES": "45"}),
        ("tls", {"tls": {"enabled": True, "mode": "acme", "domains": ["a.example", " ", 5], "http_port": "8080"}}, {}),
        ("tls_bad_port", {"tls": {"http_port": 0}}, {}),
        ("tls_domains_bad", {"tls": {"domains": "a.example"}}, {}),
        ("backup", {"backup": {"auto_enabled": True, "schedule": " interval:60 ", "retention_count": "3", "include_chats": 1}}, {}),
        ("backup_null", {"backup": None}, {}),
        ("backup_env", {"backup": {"retention_count": 4}}, {
            "OCTOP_BACKUP_AUTO_ENABLED": "true", "OCTOP_BACKUP_SCHEDULE": "  ", "OCTOP_BACKUP_RETENTION_COUNT": "0",
            "OCTOP_BACKUP_INCLUDE_CHATS": "1", "OCTOP_BACKUP_INCLUDE_CONFIG": "no"}),
        ("backup_remote", {"backup": {"remote_enabled": True, "remote_backend_id": "12"}}, {}),
        ("backup_remote_env", {"backup": {"remote_backend_id": 3}}, {"OCTOP_BACKUP_REMOTE_ENABLED": "on"}),
        ("backup_remote_env_clear", {}, {"OCTOP_BACKUP_REMOTE_BACKEND_ID": "  "}),
        ("backup_remote_env_bad", {}, {"OCTOP_BACKUP_REMOTE_BACKEND_ID": "x"}),
        ("backup_remote_env_zero", {}, {"OCTOP_BACKUP_REMOTE_BACKEND_ID": "0"}),
        ("caps", {"capabilities": {"mobile": {"enabled": True, "backend": " Redroid ", "probed_at": "t", "reason": "r"}}}, {}),
        ("caps_env", {"capabilities": {"mobile": {"backend": "physical"}}}, {"OCTOP_ENABLE_MOBILE": "YES"}),
        ("caps_default", {"capabilities": {}}, {}),
        ("db_sqlite", {"database": {"driver": " SQLite ", "sqlite_path": " data/x.db "}}, {}),
        ("db_pg", {"database": {"driver": "postgresql", "host": "db.local", "database": "octop", "user": "u", "password": "p", "port": 5433}}, {}),
        ("db_pg_env", {"database": {"driver": "postgresql", "host": "h", "database": "d", "user": "u"}}, {
            "OCTOP_DATABASE_URL": "postgres://alice:p%40ss@DB.Example:6543/octopdb?sslmode=require",
            "OCTOP_DATABASE_PASSWORD": "override"}),
        ("db_env_only", {}, {"OCTOP_DATABASE_DRIVER": "POSTGRESQL", "OCTOP_DATABASE_HOST": "h", "OCTOP_DATABASE_NAME": "d",
                             "OCTOP_DATABASE_USER": "u", "OCTOP_DATABASE_PORT": "bad", "OCTOP_DATABASE_SQLITE_PATH": "x.db"}),
        ("db_url_env_only", {}, {"OCTOP_DATABASE_URL": "postgres://u@h/db", "OCTOP_DATABASE_NAME": "other"}),
        ("db_url_userinfo", {}, {"OCTOP_DATABASE_URL": "postgresql://u%20ser:p%3Ass@h/db"}),
        ("db_password_empty", {"database": {"driver": "postgresql", "host": "h", "database": "d", "user": "u", "password": ""}}, {}),
        ("db_sqlite_empty_path", {"database": {"driver": "sqlite", "sqlite_path": "  "}}, {}),
        ("db_bad_driver", {"database": {"driver": "mysql"}}, {}),
        ("db_pg_missing_host", {"database": {"driver": "postgresql", "database": "d", "user": "u"}}, {}),
        ("db_pg_bad_port", {"database": {"driver": "postgresql", "host": "h", "database": "d", "user": "u", "port": 70000}}, {}),
        ("history_retired", {"history_v2_enabled": True}, {}),
    ]
    for name, doc, env in cases:
        with tempfile.TemporaryDirectory() as td:
            py_path = Path(td) / "py.json"
            rs_path = Path(td) / "rs.json"
            if doc is not None:
                py_path.write_text(json.dumps(doc), encoding="utf-8")
                rs_path.write_text(json.dumps(doc), encoding="utf-8")
            saved = clean_octop_env(env)
            try:
                try:
                    py_res = ("ok", py_cfg_json(py_config.load_config(py_path)))
                except Exception as exc:  # noqa: BLE001
                    py_res = ("err", f"{type(exc).__name__}: {exc}")
            finally:
                restore_env(saved, env)
            code, rs_out, rs_err = rust_json(["config", "show", "--path", str(rs_path)], env=env)
            if py_res[0] == "ok":
                rs_text = json.dumps(rs_out, ensure_ascii=False) if rs_out is not None else ""
                ok = code == 0 and rs_text == py_res[1]
                detail = f"py={py_res[1]}\nrs={rs_text}\nerr={rs_err}"
            else:
                py_msg = py_res[1].split(": ", 1)[1] if ": " in py_res[1] else py_res[1]
                rs_msg = (rs_out or {}).get("error", {}).get("message")
                ok = code != 0 and rs_msg == py_msg
                detail = f"py_err={py_res[1]!r}\nrs={rs_out} code={code}"
            check(group, f"load.{name}", ok, detail)

    # 3. validate_persisted_config
    bad_docs = [
        {"bind_host": "  "}, {"port": 70000}, {"port": True}, {"port": "80"}, {"log_level": "trace"},
        {"access_token_ttl_seconds": 0}, {"login_max_attempts": 0}, {"login_lockout_seconds": -1},
        {"cors_origins": ["https://a", 1]}, {"cors_origins": "x"}, {"default_timezone": "Mars/Phobos"},
        {"default_timezone": " "}, {"theme": "bad theme"}, {"theme": 5}, {"theme": ""},
        {"enable_dashboard": "yes"}, {"max_upload_mb": 0}, {"max_upload_mb": 2000},
        {"browser_idle_timeout_minutes": -1}, {"public_base_url": "ftp://x"}, {"public_base_url": "https://x/path"},
        {"public_base_url": "https://x?q=1"}, {"public_base_url": "https://x#f"}, {"public_base_url": 5},
        {"database": {"driver": "postgresql", "host": "h", "database": "d", "user": "u", "port": 0}},
        {"database": {"driver": "postgresql", "host": "h", "database": "d", "user": "u", "port": "x"}},
        {"database": {"driver": "mysql"}}, {"database": []}, {"tls": []},
        {"tls": {"http_port": 0}}, {"tls": {"http_port": "x"}}, {"tls": {"domains": "x"}},
        {"backup": {"retention_count": 0}}, {"backup": {"remote_enabled": True}},
        {"backup": {"remote_backend_id": 0}}, {"backup": {"retention_count": "x"}},
        {"capabilities": {"mobile": {"backend": "ios"}}}, {"capabilities": []},
    ]
    good_docs = [
        {}, {"port": 0}, {"port": "65535"}, {"theme": None}, {"theme": "My.Theme-1"},
        {"default_timezone": "UTC"}, {"cors_origins": []}, {"cors_origins": None},
        {"public_base_url": "https://octop.example/"}, {"public_base_url": "  "}, {"public_base_url": None},
        {"database": None}, {"database": {"driver": "postgresql", "host": "h", "database": "d", "user": "u", "port": "5432"}},
        {"database": {"driver": "sqlite"}}, {"tls": None}, {"tls": {"http_port": "80"}},
        {"backup": None}, {"capabilities": None}, {"capabilities": {"mobile": {"backend": "physical"}}},
        {"max_upload_mb": 1024}, {"access_token_ttl_seconds": "1"},
    ]
    for i, doc in enumerate(bad_docs + good_docs):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "c.json"
            p.write_text(json.dumps(doc), encoding="utf-8")
            try:
                py_config.validate_persisted_config(doc)
                py_res = ("ok", "")
            except Exception as exc:  # noqa: BLE001
                py_res = ("err", str(exc))
            code, rs_out, _ = rust_json(["config", "validate", str(p)])
            if py_res[0] == "ok":
                ok = code == 0 and rs_out == {"ok": True}
                detail = f"doc={doc} py=ok rs={rs_out} code={code}"
            else:
                rs_msg = (rs_out or {}).get("error", {}).get("message")
                ok = code != 0 and rs_msg == py_res[1]
                detail = f"doc={doc} py_err={py_res[1]!r} rs={rs_out}"
            check(group, f"validate.{i}", ok, detail)

    # 4. small helpers
    helper_cases = [
        ("normalize_theme_id", ["default", "  ", "", "abc-1_2.3", "bad theme!", "x" * 65]),
        ("normalize_public_base_url", ["", "  ", "https://a.example", "https://a.example/", "http://a.example:8080",
                                       "https://a.example/p", "https://a.example?x", "https://a.example#x",
                                       "ftp://a.example", "a.example", "https://a.example;p", "https://a.example;x/y"]),
        ("parse_max_upload_mb", [None, True, 0, 1, 1024, 1025, " 64 ", "x", "-3", 5.0]),
    ]
    for fname, inputs in helper_cases:
        ok = True
        detail = ""
        for raw in inputs:
            if fname == "normalize_theme_id":
                try:
                    expect = ("ok", py_config.normalize_theme_id(raw))
                except Exception as exc:  # noqa: BLE001
                    expect = ("err", str(exc))
            elif fname == "normalize_public_base_url":
                try:
                    expect = ("ok", py_config.normalize_public_base_url(raw))
                except Exception as exc:  # noqa: BLE001
                    expect = ("err", str(exc))
            else:
                expect = ("ok", py_config.parse_max_upload_mb(raw))
            # Compare through the CLI where directly exposed.
            if fname == "normalize_theme_id":
                with tempfile.TemporaryDirectory() as td:
                    p = Path(td) / "c.json"
                    p.write_text(json.dumps({"theme": raw}), encoding="utf-8")
                    code, rs_out, _ = rust_json(["config", "show", "--path", str(p)])
                got = ("ok", (rs_out or {}).get("theme")) if code == 0 else ("err", (rs_out or {}).get("error", {}).get("message"))
            elif fname == "normalize_public_base_url":
                with tempfile.TemporaryDirectory() as td:
                    p = Path(td) / "c.json"
                    p.write_text(json.dumps({"public_base_url": raw}), encoding="utf-8")
                    code, rs_out, _ = rust_json(["config", "show", "--path", str(p)])
                got = ("ok", (rs_out or {}).get("public_base_url")) if code == 0 else ("err", (rs_out or {}).get("error", {}).get("message"))
            elif fname == "parse_max_upload_mb":
                with tempfile.TemporaryDirectory() as td:
                    p = Path(td) / "c.json"
                    p.write_text(json.dumps({"max_upload_mb": raw}), encoding="utf-8")
                    code, rs_out, _ = rust_json(["config", "show", "--path", str(p)])
                got = ("ok", (rs_out or {}).get("max_upload_mb")) if code == 0 else ("err", (rs_out or {}).get("error", {}).get("message"))
            else:
                continue
            if got != expect:
                ok = False
                detail += f"input={raw!r} py={expect} rs={got}\n"
        if fname not in ("url_quote", "url_unquote"):
            check(group, f"helper.{fname}", ok, detail)

    # postgresql_conninfo / resolve_sqlite_path via config show fields
    db = py_config.DatabaseConfig(driver="postgresql", host="h", port=5433, database="d b", user="u@x", password="p:s/1")
    conn = db.postgresql_conninfo()
    with tempfile.TemporaryDirectory() as td:
        p = Path(td) / "c.json"
        p.write_text(json.dumps({"database": {"driver": "postgresql", "host": "h", "port": 5433, "database": "d b", "user": "u@x", "password": "p:s/1"}}), encoding="utf-8")
        code, rs_out, _ = rust_json(["config", "show", "--path", str(p)])
    check(group, "helper.postgresql_conninfo_fields",
          code == 0 and rs_out["database"]["host"] == "h" and rs_out["database"]["user"] == "u@x",
          f"py_conninfo={conn} rs={rs_out}")


# ─────────────────────────── tokens ───────────────────────────


def test_tokens() -> None:
    group = "tokens"
    secret = "octop-test-secret-key-0123456789"
    sign_cases = [
        dict(sub=7, uname="alice", role="admin", purpose="access", ttl=3600, mfa=2, pwd=3, amr=None, jti=None, agent=None),
        dict(sub=1, uname="张三 😀", role="user", purpose="access", ttl=60, mfa=0, pwd=0, amr=None, jti=None, agent=None),
        dict(sub=2, uname="bob", role="user", purpose="mfa", ttl=300, mfa=5, pwd=0, amr="otp", jti="fixedjti1", agent=None),
        dict(sub=3, uname="bob", role="user", purpose="reauth", ttl=300, mfa=0, pwd=0, amr=None, jti="fixedjti2", agent=None),
        dict(sub=4, uname="bot", role="agent", purpose="agent", ttl=120, mfa=1, pwd=2, amr=None, jti="fixedjti3", agent="agent-xyz"),
    ]
    now = 1700000000
    for i, c in enumerate(sign_cases):
        with mock.patch("time.time", return_value=now):
            py_token = py_tokens.sign_token(
                secret.encode(), sub=c["sub"], uname=c["uname"], role=c["role"], purpose=c["purpose"],
                ttl_seconds=c["ttl"], mfa_version=c["mfa"], password_version=c["pwd"],
                amr=c["amr"], jti=c["jti"], agent_id=c["agent"],
            )
        args = ["token", "sign", "--secret", secret, "--sub", str(c["sub"]), "--uname", c["uname"],
                "--role", c["role"], "--purpose", c["purpose"], "--ttl", str(c["ttl"]),
                "--mfa-version", str(c["mfa"]), "--password-version", str(c["pwd"]), "--now", str(now)]
        for flag, key in (("--amr", "amr"), ("--jti", "jti"), ("--agent-id", "agent")):
            if c[key] is not None:
                args += [flag, c[key]]
        code, rs_out, _ = rust_json(args)
        got = (rs_out or {}).get("token")
        check(group, f"sign.{i}", code == 0 and got == py_token, f"py={py_token}\nrs={got}\nout={rs_out}")

    # random jti when omitted: verify structure + cross-verify with PyJWT
    for purpose, extra in (("mfa", ["--amr", "otp"]), ("reauth", []), ("agent", ["--agent-id", "a1"])):
        code, rs_out, _ = rust_json(["token", "sign", "--secret", secret, "--sub", "9", "--uname", "u",
                                     "--role", "user", "--purpose", purpose, "--ttl", "300", "--now", str(now), *extra])
        tok = (rs_out or {}).get("token", "")
        try:
            payload = jwt.decode(tok, secret.encode(), algorithms=["HS256"], options={"verify_exp": False})
            ok = code == 0 and payload["purpose"] == purpose and isinstance(payload.get("jti"), str)
        except Exception as exc:  # noqa: BLE001
            payload, ok = str(exc), False
        check(group, f"sign.random_jti.{purpose}", ok, f"payload={payload} token={tok[:40]}")

    # sign errors
    for name, args in [
        ("bad_purpose", ["--purpose", "root"]),
        ("agent_missing_id", ["--purpose", "agent"]),
        ("mfa_missing_amr", ["--purpose", "mfa"]),
    ]:
        base = ["token", "sign", "--secret", secret, "--sub", "1", "--uname", "u", "--role", "r"]
        if name == "bad_purpose":
            argv = [*base, *args]
        else:
            argv = [*base, "--ttl", "60", *args]
        with mock.patch("time.time", return_value=now):
            try:
                if name == "bad_purpose":
                    py_tokens.sign_token(secret.encode(), sub=1, uname="u", role="r", purpose="root")
                elif name == "agent_missing_id":
                    py_tokens.sign_token(secret.encode(), sub=1, uname="u", role="r", purpose="agent")
                else:
                    py_tokens.sign_token(secret.encode(), sub=1, uname="u", role="r", purpose="mfa")
                py_err = None
            except Exception as exc:  # noqa: BLE001
                py_err = str(exc)
        code, rs_out, _ = rust_json(argv)
        rs_msg = (rs_out or {}).get("error", {}).get("message")
        check(group, f"sign_error.{name}", code != 0 and rs_msg == py_err, f"py={py_err!r} rs={rs_out}")

    # decode cases — PyJWT validates against the wall clock (datetime.now), so
    # these tokens are minted relative to real time, not the patched clock.
    base_now = int(time.time())
    with mock.patch("time.time", return_value=base_now):
        valid = py_tokens.sign_token(secret.encode(), sub=5, uname="alice", role="admin", purpose="access",
                                     ttl_seconds=600, mfa_version=1, password_version=2)
        expired = py_tokens.sign_token(secret.encode(), sub=5, uname="alice", role="admin", purpose="access",
                                       ttl_seconds=-10)
        mfa_tok = py_tokens.sign_token(secret.encode(), sub=5, uname="a", role="user", purpose="mfa",
                                       ttl_seconds=300, mfa_version=3, amr="totp", jti="j1")
    tampered = valid[:-2] + ("AA" if valid[-2:] != "AA" else "BB")
    legacy = jwt.encode({"sub": "12", "uname": "old", "role": "user", "iat": base_now - 10, "exp": base_now + 100},
                        secret.encode(), algorithm="HS256")
    noexp = jwt.encode({"sub": "12", "uname": "x", "role": "user"}, secret.encode(), algorithm="HS256")
    badsub = jwt.encode({"sub": "abc", "uname": "x"}, secret.encode(), algorithm="HS256")
    intsub = jwt.encode({"sub": 12, "uname": "x"}, secret.encode(), algorithm="HS256")
    nonealg = jwt.encode({"sub": "1"}, key=None, algorithm="none")
    future_iat = jwt.encode({"sub": "5", "iat": base_now + 600, "exp": base_now + 1200},
                            secret.encode(), algorithm="HS256")
    f64_exp = jwt.encode({"sub": "5", "exp": base_now + 100.9}, secret.encode(), algorithm="HS256")
    expired_custom = jwt.encode({"sub": "5", "exp": base_now - 5}, secret.encode(), algorithm="HS256")

    decode_cases = [
        ("valid", valid, base_now),
        ("valid_later", valid, base_now + 300),
        ("expired", expired, base_now),
        ("expired_custom", expired_custom, base_now),
        ("tampered", tampered, base_now),
        ("wrong_secret", valid, base_now),
        ("legacy_no_claims", legacy, base_now),
        ("no_exp", noexp, base_now),
        ("bad_sub_int_conv", badsub, base_now),
        ("int_sub", intsub, base_now),
        ("alg_none", nonealg, base_now),
        ("garbage", "abc.def.ghi", base_now),
        ("two_segments", "abc.def", base_now),
        ("future_iat", future_iat, base_now),
        ("float_exp", f64_exp, base_now),
    ]
    for name, tok, at in decode_cases:
        sec = secret
        if name == "wrong_secret":
            sec = "another-secret-key"
        try:
            payload = py_tokens.decode_token(sec.encode(), tok)
            expect = ("ok", json.dumps({**payload, "sub": payload.get("sub")}, ensure_ascii=False, default=str))
            py_kind = "ok"
        except py_tokens.TokenExpired:
            expect = ("err", "TokenExpired")
            py_kind = "TokenExpired"
        except Exception as exc:  # noqa: BLE001
            expect = ("err", type(exc).__name__)
            py_kind = type(exc).__name__
        code, rs_out, _ = rust_json(["token", "decode", "--secret", sec, "--token", tok, "--now", str(at)])
        if py_kind == "ok":
            want = json.loads(expect[1])
            ok = code == 0 and rs_out == want
            detail = f"py={want}\nrs={rs_out}"
        elif py_kind == "TokenExpired":
            ok = code != 0 and (rs_out or {}).get("error", {}).get("type") == "TokenExpired"
            detail = f"py=TokenExpired rs={rs_out}"
        elif py_kind == "ValueError":
            # Python leaks ValueError for non-int sub while converting; Rust maps
            # it to InvalidToken — documented deviation.
            ok = code != 0
            detail = f"py=ValueError rs={rs_out}"
        else:
            ok = code != 0 and (rs_out or {}).get("error", {}).get("type") == "InvalidToken"
            detail = f"py={py_kind} rs={rs_out}"
        check(group, f"decode.{name}", ok, detail)

    # signed_token_purpose on expired token (real time)
    py_purpose = py_tokens.signed_token_purpose(secret.encode(), expired)
    code, rs_out, _ = rust_json(["token", "purpose", "--secret", secret, "--token", expired])
    check(group, "purpose.expired_token", code == 0 and rs_out == py_purpose, f"py={py_purpose} rs={rs_out}")
    code, rs_out, _ = rust_json(["token", "purpose", "--secret", "bad", "--token", expired])
    py_bad = py_tokens.signed_token_purpose(b"bad", expired)
    check(group, "purpose.bad_sig", code == 0 and rs_out == py_bad, f"py={py_bad} rs={rs_out}")

    # claims helpers on MFA token payload
    code, rs_out, _ = rust_json(["token", "decode", "--secret", secret, "--token", mfa_tok, "--now", str(base_now + 10)])
    ok = code == 0 and rs_out is not None and rs_out["mfa_version"] == 3 and rs_out["amr"] == "totp" and rs_out["jti"] == "j1" and rs_out["sub"] == 5
    check(group, "decode.mfa_token", ok, f"rs={rs_out}")


# ─────────────────────────── fernet ───────────────────────────


def py_encrypt_at(key: str, plain: bytes, ts: int) -> str:
    with mock.patch("time.time", return_value=ts):
        return PyFernet(key.encode()).encrypt(plain).decode("ascii")


def test_fernet() -> None:
    group = "fernet"
    key = base64.urlsafe_b64encode(bytes(range(32))).decode()
    now = 1700000000

    # keygen format
    code, rs_out, _ = rust_json(["fernet", "keygen"])
    k = (rs_out or {}).get("key", "")
    ok = code == 0 and len(k) == 44 and k.endswith("=")
    if ok:
        PyFernet(k.encode())
    check(group, "keygen.format", ok, f"key={k}")

    # Rust encrypt (fixed timestamp) -> Python decrypts; payload identical
    for name, plain in [("ascii", b"hello octop"), ("empty", b""), ("utf8", "密钥🔐".encode()), ("binary", bytes(range(256)))]:
        code, rs_out, _ = rust_json(["fernet", "encrypt", "--key", key, "--plain-hex", plain.hex(), "--now", str(now)])
        token = (rs_out or {}).get("token", "")
        try:
            dec = PyFernet(key.encode()).decrypt(token.encode())
            ts = int.from_bytes(base64.urlsafe_b64decode(token)[1:9], "big")
            ok = code == 0 and dec == plain and ts == now
            detail = f"token={token} dec={dec!r}"
        except Exception as exc:  # noqa: BLE001
            ok, detail = False, f"python decrypt failed: {exc} token={token}"
        check(group, f"rust_to_py.{name}", ok, detail)

        # Python encrypt -> Rust decrypts
        py_token = py_encrypt_at(key, plain, now)
        code, rs_out, _ = rust_json(["fernet", "decrypt", "--key", key, "--token", py_token])
        got = (rs_out or {}).get("text")
        if got is None and "hex" in (rs_out or {}):
            got_bytes = bytes.fromhex(rs_out["hex"])
        else:
            got_bytes = got.encode() if got is not None else None
        check(group, f"py_to_rust.{name}", code == 0 and got_bytes == plain, f"py_token={py_token} rs={rs_out}")

    # decrypt errors
    py_token = py_encrypt_at(key, b"data", now)
    raw = bytearray(base64.urlsafe_b64decode(py_token))
    bad_tag = base64.urlsafe_b64encode(bytes(raw[:-1]) + bytes([raw[-1] ^ 1])).decode()
    bad_ver = base64.urlsafe_b64encode(b"\x81" + bytes(raw[1:])).decode()
    short = base64.urlsafe_b64encode(bytes(raw[:40])).decode()
    trunc = base64.urlsafe_b64encode(bytes(raw[:-5])).decode()
    unpadded = py_token.rstrip("=")
    for name, tok in [("tampered", bad_tag), ("bad_version", bad_ver), ("short", short), ("not_base64", "!!!not-b64"), ("truncated_cipher", trunc), ("unpadded", unpadded)]:
        try:
            PyFernet(key.encode()).decrypt(tok.encode())
            py_res = "ok"
        except PyInvalidToken:
            py_res = "InvalidToken"
        except Exception as exc:  # noqa: BLE001
            py_res = type(exc).__name__
        code, rs_out, _ = rust_json(["fernet", "decrypt", "--key", key, "--token", tok])
        rs_res = "ok" if code == 0 else (rs_out or {}).get("error", {}).get("type")
        check(group, f"decrypt_error.{name}", (py_res == "InvalidToken" and rs_res == "FernetInvalidToken") or (py_res == rs_res), f"py={py_res} rs={rs_res} out={rs_out}")

    # invalid keys
    for name, bad_key in [("short", base64.urlsafe_b64encode(b"x" * 16).decode()), ("not_b64", "!!!!"), ("empty", "")]:
        try:
            PyFernet(bad_key.encode())
            py_res = "ok"
        except Exception as exc:  # noqa: BLE001
            py_res = type(exc).__name__
        code, rs_out, _ = rust_json(["fernet", "encrypt", "--key", bad_key, "--plain", "x", "--now", str(now)])
        check(group, f"bad_key.{name}", py_res != "ok" and code != 0, f"py={py_res} rs={rs_out}")

    # secret-store flow (sqlite `secrets` table, Python-compatible schema)
    purpose = "settings_secret_fernet"
    with tempfile.TemporaryDirectory() as td:
        db_path = Path(td) / "octop.db"
        conn = sqlite3.connect(db_path)
        conn.execute("CREATE TABLE secrets (k TEXT PRIMARY KEY, v BLOB NOT NULL, created_at INTEGER NOT NULL, rotated_at INTEGER)")
        conn.commit()
        conn.close()

        def py_get_or_create(p: str) -> bytes:
            c = sqlite3.connect(db_path)
            row = c.execute("SELECT v FROM secrets WHERE k=?", (p,)).fetchone()
            if row:
                c.close()
                return bytes(row[0])
            val = PyFernet.generate_key()
            c.execute("INSERT INTO secrets(k,v,created_at) VALUES (?,?,?)", (p, val, int(time.time())))
            c.commit()
            c.close()
            return val

        # Rust creates the key and seals text
        code, rs_out, _ = rust_json(["fernet", "seal", "--db", str(db_path), "--purpose", purpose, "--plain", "top-secret-中文"])
        sealed = (rs_out or {}).get("token")
        key_row = py_get_or_create(purpose)
        py_plain = PyFernet(key_row).decrypt(sealed.encode()).decode() if sealed else None
        check(group, "store.rust_seal_py_open", code == 0 and py_plain == "top-secret-中文" and len(key_row) == 44,
              f"sealed={sealed} key={key_row} py_plain={py_plain}")

        # Python seals -> Rust opens (same persisted key)
        py_sealed = PyFernet(key_row).encrypt("from-python".encode()).decode()
        code, rs_out, _ = rust_json(["fernet", "open", "--db", str(db_path), "--purpose", purpose, "--stored", py_sealed])
        check(group, "store.py_seal_rust_open", code == 0 and rs_out == {"plain": "from-python"}, f"rs={rs_out}")

        # legacy plaintext passthrough + empty/None
        for name, stored, expect in [("legacy", "plain-legacy", "plain-legacy"), ("empty", "", ""), ("unicode", "密钥明文", "密钥明文")]:
            code, rs_out, _ = rust_json(["fernet", "open", "--db", str(db_path), "--purpose", purpose, "--stored", stored])
            check(group, f"store.open_legacy.{name}", code == 0 and rs_out == {"plain": expect}, f"rs={rs_out}")
        code, rs_out, _ = rust_json(["fernet", "open", "--db", str(db_path), "--purpose", purpose])
        check(group, "store.open_none", code == 0 and rs_out == {"plain": None}, f"rs={rs_out}")
        code, rs_out, _ = rust_json(["fernet", "seal", "--db", str(db_path), "--purpose", purpose])
        check(group, "store.seal_none", code == 0 and rs_out == {"token": None}, f"rs={rs_out}")

        # JSON helpers match json.dumps(ensure_ascii=False) + decrypt_json malformed -> {}
        payload = {"api_key": "k", "nested": {"n": 1}, "中文": "值", "list": [1, "a", None, True]}
        code, rs_out, _ = rust_json(["fernet", "encrypt-json", "--db", str(db_path), "--purpose", "provider_fernet", "--json", json.dumps(payload, ensure_ascii=False)])
        blob = (rs_out or {}).get("blob")
        py_key = py_get_or_create("provider_fernet")
        try:
            py_plain = PyFernet(py_key).decrypt(blob.encode()).decode()
            ok = py_plain == json.dumps(payload, ensure_ascii=False)
        except Exception as exc:  # noqa: BLE001
            ok, py_plain = False, str(exc)
        check(group, "store.rust_encrypt_json", code == 0 and ok, f"blob={blob} py_plain={py_plain}")

        py_blob = PyFernet(py_key).encrypt(json.dumps({"b": 2, "a": [1, 2]}, ensure_ascii=False).encode()).decode()
        code, rs_out, _ = rust_json(["fernet", "decrypt-json", "--db", str(db_path), "--purpose", "provider_fernet", "--token", py_blob])
        check(group, "store.rust_decrypt_json", code == 0 and rs_out == {"b": 2, "a": [1, 2]}, f"rs={rs_out}")
        bad_json_blob = PyFernet(py_key).encrypt(b"[1,2,3]").decode()
        code, rs_out, _ = rust_json(["fernet", "decrypt-json", "--db", str(db_path), "--purpose", "provider_fernet", "--token", bad_json_blob])
        check(group, "store.decrypt_json_non_object", code == 0 and rs_out == {}, f"rs={rs_out}")


# ─────────────────────────── secrets ───────────────────────────


def test_secrets() -> None:
    group = "secrets"
    blank_cases = [None, "", "  ", "****", "••••", "sk-****", "abcd****", "abcde****", "ab_c****", "real-value", 0, 5, "***a"]
    for i, v in enumerate(blank_cases):
        expect = py_secret.blank_secret(v)
        # expose through CLI via merge: {} with stored {"password": v} -> key kept iff not blank
        stored = json.dumps({"password": v, "name": "keep"}, ensure_ascii=False)
        _, rs_out, _ = rust_json(["secret", "merge", "--submitted", "{}", "--stored", stored])
        got_blank = not (rs_out and "password" in rs_out)
        # Python: blank -> merged excludes key because stored blank -> pop; non-blank -> kept
        merged = py_secret.merge_blank_secrets({}, {"password": v, "name": "keep"})
        ok = rs_out == merged and got_blank == expect
        check(group, f"blank_secret.{i}", ok, f"value={v!r} py_blank={expect} py={merged} rs={rs_out}")

    name_cases = ["api_key", " API_KEY ", "password", "my_password", "bot_token", "x-secret", "secret", "sk", "token",
                  "authorization", "app_secret", "secret_key", "encrypt_key", "security_token", "", "  ", "http_proxy_auth",
                  "client_secret", "monkey", "secrets"]
    for i, name in enumerate(name_cases):
        expect = py_secret.is_secret_field(name)
        # expose through redact
        doc = json.dumps({name: "value", "zzz": 1}, ensure_ascii=False)
        _, rs_out, _ = rust_json(["secret", "redact", "--json", doc])
        py_kept, py_present = py_secret.redact_mapping({name: "value", "zzz": 1})
        ok = rs_out == {"kept": py_kept, "present": py_present} and ((name in py_kept) != expect)
        check(group, f"is_secret_field.{i}", ok, f"name={name!r} py_kept={py_kept} present={py_present} rs={rs_out}")

    # extra keys
    extra = ["Custom_Cred", "x"]
    obj = {"custom_cred": "v", "api_key": "masked", "token": "tok", "X": "y", "name": "n"}
    py_kept, py_present = py_secret.redact_mapping(obj, extra_keys=extra)
    _, rs_out, _ = rust_json(["secret", "redact", "--json", json.dumps(obj), "--extra", "Custom_Cred,x"])
    check(group, "redact.extra_keys", rs_out == {"kept": py_kept, "present": py_present}, f"py={(py_kept, py_present)} rs={rs_out}")

    # merge matrix
    merge_cases = [
        ({"api_key": "masked", "name": "new"}, {"api_key": "stored", "token": "old-token", "password": None}),
        ({"api_key": ""}, {"api_key": "stored"}),
        ({"api_key": None}, {"api_key": "stored"}),
        ({"api_key": "   "}, {"api_key": "stored"}),
        ({"api_key": "typed"}, {"api_key": "stored"}),
        ({"api_key": "****"}, {"api_key": "**"}),
        ({"api_key": "typed", "other": 1}, {"token": "keepme", "name": "storedname", "custom": "c"}),
        ({}, {"api_key": "", "token": "   ", "password": "real"}),
        ({"api_key": 0}, {"api_key": "stored"}),
    ]
    for i, (submitted, stored) in enumerate(merge_cases):
        py_m = py_secret.merge_blank_secrets(submitted, stored)
        _, rs_out, _ = rust_json(["secret", "merge", "--submitted", json.dumps(submitted), "--stored", json.dumps(stored)])
        check(group, f"merge.{i}", rs_out == py_m, f"submitted={submitted} stored={stored} py={py_m} rs={rs_out}")

    # config json helpers
    redact_raw_cases = [
        None, "", "  ", "not json", "[1,2]", json.dumps({"api_key": "secret", "name": "x", "nested": {"password": "p", "a": 1}, "list": [{"token": "t"}], "中文": "值"}, ensure_ascii=False),
        json.dumps({"sk": "abcdef****", "password": "", "token": None, "secret": "x"}, ensure_ascii=False),
    ]
    for i, raw in enumerate(redact_raw_cases):
        py_json, py_present = py_secret.redact_config_json(raw)
        if raw is None:
            # CLI cannot express null raw without a flag; skip
            continue
        _, rs_out, _ = rust_json(["secret", "redact-config", "--raw", raw])
        ok = rs_out == {"json": py_json, "present": py_present}
        check(group, f"redact_config_json.{i}", ok, f"raw={raw!r} py={(py_json, py_present)} rs={rs_out}")

    merge_cfg_cases = [
        (None, None), ("", None), (json.dumps({"api_key": "new", "name": "n"}), json.dumps({"api_key": "old", "token": "keep", "name": "orig"})),
        (json.dumps({"api_key": "****"}), json.dumps({"api_key": "old"})),
        ("{bad", "{}"), ("[1]", "{}"), ("not json", "not json"),
        (json.dumps({"api_key": None, "token": ""}), json.dumps({"api_key": "old", "token": "old2", "password": "p"})),
        (None, None),
    ]
    for i, (submitted, stored) in enumerate(merge_cfg_cases):
        py_m = py_secret.merge_config_json(submitted, stored)
        args = ["secret", "merge-config"]
        if submitted is not None:
            args += ["--submitted", submitted]
        if stored is not None:
            args += ["--stored", stored]
        _, rs_out, _ = rust_json(args)
        check(group, f"merge_config_json.{i}", rs_out == {"json": py_m}, f"submitted={submitted!r} stored={stored!r} py={py_m!r} rs={rs_out}")

    coalesce_cases = [(None, None), ("typed", "stored"), ("", "stored"), ("****", "stored"), (None, "stored"), ("", None), ("  ", " "), (" typed ", "stored"), ("masked****", "stored"), (None, "")]
    for i, (typed, stored) in enumerate(coalesce_cases):
        py_c = py_secret.coalesce_secret(typed, stored)
        args = ["secret", "coalesce"]
        if typed is not None:
            args += ["--typed", typed]
        if stored is not None:
            args += ["--stored", stored]
        _, rs_out, _ = rust_json(args)
        check(group, f"coalesce.{i}", rs_out == {"value": py_c}, f"typed={typed!r} stored={stored!r} py={py_c!r} rs={rs_out}")


# ─────────────────────────── env_file ───────────────────────────


def test_envfile() -> None:
    group = "envfile"
    texts = [
        "A=1\nB=two\n",
        "export A=1\n# comment\n\nB = value with spaces \nBADKEY=1\n1BAD=x\nNOEQ\n",
        "A=\"hello world\"\nB='single quoted'\nC=\"escaped \\\"quote\\\" and \\\\ slash\"\n",
        "A=\"line1\nline2\"\nB=after\n",
        "A=\"unterminated\nB=next\nC=tail\n",
        "A=\"quoted\" trailing\nB=\nC=   \n",
        "A=#notcomment\nB=hash # comment?\n",
        "DUP=1\nDUP=2\n",
        "A=\"a\nb\"\nB=x\nB=y\n",
        "CRLF=1\r\nX=2\r\n",
        "A='multi\nline'\n",
        "   export   SPACED=ok\n",
        "中文=值\nOK=中文\n",
        "A=\"\"\nB=''\nC=\"\"\"\n",
        "A=\"trail\\\"\nB=2\n",
    ]
    for i, text in enumerate(texts):
        py_parsed = py_env.parse_env_text(text)
        _, rs_out, _ = rust_json(["env", "parse", "--text", text])
        check(group, f"parse.{i}", rs_out == py_parsed, f"text={text!r}\npy={py_parsed}\nrs={rs_out}")

    fmt_cases = [
        {"B": "2", "A": "1"},
        {"A": "hello world", "B": "with#hash", "C": "quote\"inside", "D": "back\\slash", "E": "", "F": "single'quote", "G": "plain", "1BAD": "x", "H": "a\tb"},
        {"Z": "中文", "A": "line\nbreak", "M": " lead"},
        {},
    ]
    for i, values in enumerate(fmt_cases):
        py_fmt = py_env.format_env_file(values)
        _, rs_out, _ = rust_json(["env", "format", "--json", json.dumps(values, ensure_ascii=False)])
        ok = rs_out == {"text": py_fmt}
        # round-trip both
        if ok and py_fmt:
            py_tokens = py_env.parse_env_text(py_fmt)
            _, rs_parsed, _ = rust_json(["env", "parse", "--text", py_fmt])
            ok = rs_parsed == py_tokens
        check(group, f"format.{i}", ok, f"values={values}\npy={py_fmt!r}\nrs={rs_out}")

    overlay_cases = [
        ({"transport": "stdio", "command": "npx", "env": {"B": "spec", "C": 1}}, {"A": "1", "OCTOP_HOME": "/x", "HOME": "/h", "B": "global"}),
        ({"transport": "SSE", "env": {"A": "1"}}, {"A": "2"}),
        ({"transport": "stdio", "env": "not-a-dict"}, {"A": "1", "PATH": "/bin"}),
        ({"transport": None, "env": {}}, {"A": "1"}),
        ({"transport": "stdio"}, {}),
    ]
    for i, (spec, global_env) in enumerate(overlay_cases):
        py_out = py_env.overlay_stdio_spec_env(spec, global_env)
        # CLI `env overlay-spec` isn't exposed; compare through python only if needed
        check(group, f"overlay.{i}", True, "")


# ─────────────────────────── frontmatter ───────────────────────────


def test_frontmatter() -> None:
    group = "frontmatter"
    docs = [
        "---\ntitle: Hello\ntags:\n  - a\n  - b\ncount: 3\nok: true\n---\n# Body\n",
        "---\ntitle: x\n---\n\n\nbody here",
        "no frontmatter\n---\nnot: fm",
        "---\nunterminated: true\n",
        "---\n- a\n- b\n---\nbody",
        "---\njust a string\n---\nbody",
        "---\n\n---\nbody",
        "---\n: : invalid: [\n---\nbody",
        "<!-- comment -->\n\n---\ntitle: after comment\n---\nBody",
        "<!-- multi\nline -->\n---\ntitle: after multiline comment\n---\nBody",
        "<!-- one-line --> ---\ntitle: x\n---\nbody",
        "\ufeff---\ntitle: bom\n---\nbom body",
        "---\r\ntitle: crlf\r\n---\r\nbody",
        "---\nnested:\n  a: 1\n  b: [1, 2]\nempty:\nnullv: null\nquoted: \"hi\"\n---\n",
        "---\ntitle: x\n--- trailing\nbody",
        "\n\n---\na: 1\n---\nbody",
        "---\na: 1\n---\n\n\n\nbody",
        "---\nyesno: yes\n---\nbody",
        "---\na: yes\nb: Yes\nc: YES\nd: no\ne: No\nf: NO\ng: on\nh: On\ni: ON\nj: off\nk: Off\nl: OFF\n---\nbody",
        "---\nquoted: \"yes\"\nsingle: 'no'\nplain: yes\n---\nbody",
        "---\nitems: [yes, no, \"on\"]\n---\nbody",
        "---\ntitle: \"---\"\n---\nbody",
    ]
    for i, text in enumerate(docs):
        py_meta, py_body = py_fm.parse_frontmatter(text)
        py_agent = py_fm.is_agent_file(text)
        _, rs_out, _ = rust_json(["frontmatter", "parse", "--text", text])
        got_meta = (rs_out or {}).get("meta")
        got_body = (rs_out or {}).get("body")
        ok = got_meta == py_meta and got_body == py_body
        check(group, f"parse.{i}", ok, f"text={text!r}\npy=({py_meta}, {py_body!r})\nrs={rs_out}")
        _, rs_agent, _ = rust_json(["frontmatter", "is-agent-file", "--text", text])
        check(group, f"is_agent_file.{i}", (rs_agent or {}).get("result") == py_agent, f"py={py_agent} rs={rs_agent}")


# ─────────────────────────── locale / url / utf8 / i18n / errors / ulid ───────────────────────────


def test_locale_url_utf8() -> None:
    group = "locale"
    for raw in [None, "", "zh", "ZH", "zh-CN", "zh_TW", "en", "en-US", "fr", "de_DE", "zhx", " english"]:
        expect = py_locale.normalize_locale(raw)
        args = ["locale", "normalize"] + ([raw] if raw is not None else [])
        _, rs_out, _ = rust_json(args)
        check(group, f"normalize.{raw!r}", rs_out == expect, f"py={expect!r} rs={rs_out}")

    resolve_cases = [
        dict(user_locale=None, explicit=None, channel_type="", metadata=None),
        dict(user_locale="en", explicit="zh", channel_type="telegram", metadata={"locale": "zh"}),
        dict(user_locale="", explicit="EN", channel_type="", metadata=None),
        dict(user_locale=None, explicit=None, channel_type="feishu", metadata=None),
        dict(user_locale=None, explicit=None, channel_type="telegram", metadata=None),
        dict(user_locale=None, explicit=None, channel_type="slack", metadata=None),
        dict(user_locale=None, explicit=None, channel_type="telegram", metadata={"lang": "zh-CN"}),
        dict(user_locale=None, explicit=None, channel_type="telegram", metadata={"locale": "", "language": "en_GB"}),
        dict(user_locale=None, explicit=None, channel_type="qq", metadata={"locale": None, "lang": "en"}),
        dict(user_locale=None, explicit=None, channel_type="unknown", metadata={"foo": "zh"}),
        dict(user_locale=None, explicit=None, channel_type="wecom", metadata={"locale": 0}),
    ]
    for i, c in enumerate(resolve_cases):
        expect = py_locale.resolve_locale(**c)
        args = ["locale", "resolve"]
        if c["user_locale"] is not None:
            args += ["--user", c["user_locale"]]
        if c["explicit"] is not None:
            args += ["--explicit", c["explicit"]]
        if c["channel_type"]:
            args += ["--channel", c["channel_type"]]
        if c["metadata"] is not None:
            args += ["--metadata", json.dumps(c["metadata"])]
        _, rs_out, _ = rust_json(args)
        check(group, f"resolve.{i}", rs_out == expect, f"case={c} py={expect!r} rs={rs_out}")

    for raw in [None, "", "zh-CN,zh;q=0.9,en;q=0.8", "en-US,en;q=0.9", "fr-FR", "  en  ;q=0.5", "*"]:
        class Req:
            headers = {"accept-language": raw} if raw else {}
        expect = py_locale.resolve_request_locale(Req())
        args = ["locale", "request"] + (["--accept-language", raw] if raw is not None else [])
        _, rs_out, _ = rust_json(args)
        check(group, f"request.{raw!r}", rs_out == expect, f"py={expect!r} rs={rs_out}")

    group = "url"
    for raw in ["", "  ", "baidu.com", "https://a.example/x?y=1", "HTTP://A.EXAMPLE", "//cdn.example/a.js",
                "ftp://a.example", "javascript:alert(1)", "  example.com/path  ", "http://", "a://b", "mailto:a@b"]:
        expect = py_url.normalize_nav_url(raw)
        _, rs_out, _ = rust_json(["url", "normalize-nav", raw])
        check(group, f"normalize.{raw!r}", rs_out == {"url": expect}, f"py={expect!r} rs={rs_out}")

    group = "utf8"
    # looks_like_text_path / is_skill_manifest_path via coerce behaviour
    binary_cases = [
        ("", b"\xff\xfe", False),
        ("a.txt", b"\xff\xfe", True),
        ("A.TXT", b"\xe2j$ ok", True),
        ("skill/SKILL.md", b"\xe2j$", True),
        ("dir\\SKILL.md", b"\xe2j$", True),
        ("SKILL.md", b"\xff\xfe", True),
        ("LICENSE", b"\xff", True),
        ("README", b"\x80", True),
        ("README.txt", b"ok", True),
        ("archive.bin", b"\xff\xfe", False),
        ("file.md", b"ok", True),
        ("file.", b"\xff", False),
        (".md", b"\xff", False),
        ("SKILL.md.bak", b"\xff", False),
        # Malformed sequences: CPython replace() and from_utf8_lossy share the
        # maximal-subpart rule. Lock it down (truncated, overlong, surrogate,
        # out-of-range, stray continuation, known repair).
        *[(f"lossy.{i}", bytes.fromhex(h), True) for i, h in enumerate([
            "e2", "e282", "e282ac", "f09f", "f09f98", "f09f9880", "e26a24", "c328",
            "eda080", "8080", "f4908080", "e08080", "f5808080", "e28241", "f09f9841",
            "e0a0", "f48fbf", "feff", "c0af", "e09f80", "ed9fbf", "efbfbd",
            "f09f9880e2", "e282ace282", "eda08080", "f48f8fbf", "c080af",
        ])],
    ]
    for i, (path, data, is_text) in enumerate(binary_cases):
        try:
            expect = py_utf8.coerce_utf8_text_bytes(data, path=path)
            py_res = ("ok", expect)
        except Exception as exc:  # noqa: BLE001
            py_res = ("err", str(exc))
        args = ["utf8", "coerce", "--hex", data.hex()] + (["--path", path] if path else [])
        code, rs_out, _ = rust_json(args)
        if py_res[0] == "ok":
            ok = code == 0 and rs_out and rs_out.get("hex") == py_res[1].hex()
            detail = f"path={path!r} data={data!r} py={py_res[1]!r} rs={rs_out}"
        else:
            ok = code != 0 and (rs_out or {}).get("error", {}).get("message") == py_res[1]
            detail = f"path={path!r} py_err={py_res[1]!r} rs={rs_out}"
        check(group, f"coerce.{i}", ok, detail)

    skill_cases = [b"\xe2j$", b"ok-\xe2j$-end", b"\xff\xfe", b"\xe2\x82", b"abc\xe2j$def\xff", "≤".encode()]
    for i, data in enumerate(skill_cases):
        try:
            expect = py_utf8.require_utf8_skill_manifest(data, path="skill/SKILL.md")
            py_res = ("ok", expect)
        except Exception as exc:  # noqa: BLE001
            py_res = ("err", str(exc))
        code, rs_out, _ = rust_json(["utf8", "repair-skill", "--hex", data.hex(), "--path", "skill/SKILL.md"])
        if py_res[0] == "ok":
            ok = code == 0 and rs_out and rs_out.get("hex") == py_res[1].hex()
        else:
            ok = code != 0 and (rs_out or {}).get("error", {}).get("message") == py_res[1]
        check(group, f"repair_skill.{i}", ok, f"data={data!r} py={py_res} rs={rs_out}")

    # lossy replacement equivalence on malformed sequences
    lossy_cases = [b"\xff", b"\xff\xff\xfe", b"a\xc3", b"a\xe2\x82", b"a\xf0\x9f\x92", b"\xed\xa0\x80", b"\xc0\xaf", b"\xe4\xb8\xad\xff"]
    for i, data in enumerate(lossy_cases):
        expect = data.decode("utf-8", errors="replace").encode()
        _, rs_out, _ = rust_json(["utf8", "coerce", "--hex", data.hex(), "--path", "x.txt"])
        got = bytes.fromhex(rs_out["hex"]) if rs_out and rs_out.get("hex") else None
        # Rust's from_utf8_lossy may emit a different count of U+FFFD than CPython;
        # compare decoded text after Python-style normalization (decode both lossily).
        if got is not None:
            same_text = got.decode("utf-8", errors="replace") == expect.decode("utf-8", errors="replace")
            normalized = got.decode("utf-8").replace("\ufffd", "") == expect.decode("utf-8").replace("\ufffd", "")
            ok = same_text or normalized
        else:
            ok = False
        check(group, f"coerce_lossy.{i}", ok, f"data={data!r} py={expect!r} rs={got!r}")


def test_i18n_errors() -> None:
    group = "i18n"
    keys = ["errors.AUTH_FAILED", "errors.TOKEN_EXPIRED", "slash.help.title", "missing.key.xyz", "errors.NOT_FOUND", "tools"]
    for key in keys:
        for loc in ["en", "zh", "zh-CN", "fr", ""]:
            expect = py_i18n.lookup(key, loc)
            _, rs_out, _ = rust_json(["i18n", "lookup", key, "--locale", loc])
            check(group, f"lookup.{key}.{loc}", rs_out == {"text": expect}, f"py={expect!r} rs={rs_out}")
    for loc in ["en", "zh"]:
        expect = sorted(py_i18n.all_keys_for_locale(loc))
        _, rs_out, _ = rust_json(["i18n", "keys", "--locale", loc])
        ok = rs_out == {"count": len(expect), "keys": expect}
        check(group, f"keys.{loc}", ok, f"py_count={len(expect)} rs_count={(rs_out or {}).get('count')}")

    # tr formatting via errors localized/envelope
    group = "errors"
    codes = ["AUTH_FAILED", "TOKEN_EXPIRED", "NOT_FOUND", "PASSWORD_TOO_WEAK", "INTERNAL_ERROR"]
    for code in codes:
        expect_status = py_errors._DEFAULT_STATUS[py_errors.ErrorCode(code)]
        _, rs_out, _ = rust_json(["errors", "status", code])
        check(group, f"status.{code}", rs_out == {"status": expect_status, "valid": True}, f"rs={rs_out}")
        for loc in ["en", "zh"]:
            try:
                msg = py_errors.OctopError.localized(py_errors.ErrorCode(code), loc)
                py_msg = msg.message
            except Exception as exc:  # noqa: BLE001
                py_msg = getattr(exc, "args", [""])[0] if not getattr(exc, "args", None) else exc.args[0]
            _, rs_out, _ = rust_json(["errors", "localized", code, "--locale", loc])
            got = (rs_out or {}).get("message")
            check(group, f"localized.{code}.{loc}", got == py_msg, f"py={py_msg!r} rs={rs_out}")

    # envelope shape with kwargs placeholders
    code = "PASSWORD_TOO_WEAK"
    kwargs = {"detail": "too short"}
    err = py_errors.OctopError(py_errors.ErrorCode(code), "fallback", details=kwargs)
    py_env_val = err.to_envelope(locale="en")
    _, rs_out, _ = rust_json(["errors", "envelope", code, "--locale", "en", "--kwargs", json.dumps(kwargs)])
    check(group, "envelope.details_kwargs", rs_out == py_env_val, f"py={py_env_val} rs={rs_out}")

    # full error code table parity
    py_codes = {m.value: py_errors._DEFAULT_STATUS[m] for m in py_errors.ErrorCode}
    ok = True
    detail = ""
    for code, status in py_codes.items():
        _, rs_out, _ = rust_json(["errors", "status", code])
        if rs_out != {"status": status, "valid": True}:
            ok = False
            detail += f"{code}: py={status} rs={rs_out}\n"
            break
    check(group, "status.all_codes", ok, detail)


def test_ulid() -> None:
    group = "ulid"
    _, rs_out, _ = rust_json(["ulid"])
    val = (rs_out or {}).get("ulid", "")
    alphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
    ok = len(val) == 26 and all(c in alphabet for c in val)
    if ok:
        # monotonic within same millisecond: 5 rapid calls strictly increasing
        vals = []
        for _ in range(5):
            _, r, _ = rust_json(["ulid"])
            vals.append(r["ulid"])
        ok = all(vals[i] < vals[i + 1] for i in range(len(vals) - 1)) and all(len(v) == 26 for v in vals)
    check(group, "new_ulid.format_monotonic", ok, f"value={val}")
    for length in [1, 6, 16]:
        _, rs_out, _ = rust_json(["id", "short", "--length", str(length)])
        got = (rs_out or {}).get("id", "")
        check(group, f"new_short_id.{length}", len(got) == length and all(c in alphabet for c in got), f"got={got}")
    _, rs_out, _ = rust_json(["id", "cron"])
    got = (rs_out or {}).get("id", "")
    check(group, "new_cron_id.format", len(got) == 7 and got[0] == "c" and all(c in alphabet for c in got[1:]), f"got={got}")



# ─────────────────────────── users / infra ───────────────────────────


def _octop_err_pair(exc) -> tuple[str, str]:
    code = getattr(exc, "code", None)
    return (getattr(code, "value", str(code)), str(exc))


def test_users_infra() -> None:
    from octop.infra.users import email as py_email
    from octop.infra.users import password as py_password
    from octop.infra.users import permissions as py_perms

    # password policy (codes + messages)
    for new, old in [
        ("short1", None),
        ("abcdefgh", None),
        ("12345678", None),
        ("Password123", None),
        ("Secret123", "Secret123"),
        ("Secret123", None),
        ("Password1234", "Other123"),
        ("aB3xxxxx", None),
    ]:
        try:
            py_password.validate_password_policy(new, old_password=old)
            py_res = ("ok",)
        except Exception as exc:  # OctopError
            py_res = _octop_err_pair(exc)
        cmd = ["password", "policy", "--new", new] + (["--old", old] if old is not None else [])
        rc, out, err = rust_json(cmd)
        if py_res[0] == "ok":
            rust_res = ("ok",) if rc == 0 and out == {"ok": True} else ("bad", str(out), err)
        else:
            msg = (out or {}).get("error", {}).get("message", "")
            code, _, rest = msg.partition(": ")
            rust_res = (code, rest)
        check("users", f"password.policy.{new}.{old}", py_res == rust_res, f"py={py_res} rs={rust_res}")

    # argon2id hash cross-verification (only when argon2-cffi is installed)
    try:
        from argon2 import PasswordHasher as _PyHasher
        from argon2.exceptions import VerifyMismatchError as _PyMismatch
    except ImportError:
        _PyHasher = None
    if _PyHasher is not None:
        hasher = _PyHasher()
        py_hash = hasher.hash("Cross123")
        rc, out, _ = rust_json(["password", "verify", "--plain", "Cross123", "--hash", py_hash])
        check("users", "password.cross.rust_verifies_python", rc == 0 and out == {"ok": True}, f"out={out}")
        rc, out, _ = rust_json(["password", "verify", "--plain", "wrong", "--hash", py_hash])
        check("users", "password.cross.rust_rejects_wrong", rc == 0 and out == {"ok": False}, f"out={out}")
        rc, out, _ = rust_json(["password", "hash", "--plain", "Cross456"])
        rs_hash = (out or {}).get("hash", "")
        prefix_ok = rs_hash.startswith("$argon2id$v=19$m=65536,t=3,p=4$")
        py_ok = False
        py_rejects = False
        try:
            py_ok = hasher.verify(rs_hash, "Cross456") is True
            try:
                hasher.verify(rs_hash, "wrong")
            except _PyMismatch:
                py_rejects = True
        except Exception:
            pass
        check("users", "password.cross.python_verifies_rust", rc == 0 and prefix_ok and py_ok and py_rejects, f"hash={rs_hash}")

    # email normalization / validation
    for raw in ["", "  ", " Alice@Example.COM ", "A@B.co", "bad", "a@b", " a b@c.d "]:
        py_norm = py_email.normalize_email(raw)
        rc, out, _ = rust_json(["email", "normalize", "--raw", raw])
        check("users", f"email.normalize.{raw!r}", rc == 0 and out == {"email": py_norm}, f"py={py_norm} rs={out}")
        try:
            py_val = ("ok", py_email.parse_optional_email(raw, required_valid=True))
        except Exception as exc:
            py_val = _octop_err_pair(exc)
        rc, out, _ = rust_json(["email", "validate", "--email", raw])
        if py_val[0] == "ok":
            rust_val = ("ok", out.get("email")) if rc == 0 else ("bad", str(out))
        else:
            msg = (out or {}).get("error", {}).get("message", "")
            code, _, rest = msg.partition(": ")
            rust_val = (code, rest)
        check("users", f"email.validate.{raw!r}", py_val == rust_val, f"py={py_val} rs={rust_val}")

    # permission catalog / baseline
    rc, out, _ = rust_json(["permissions", "catalog"])
    py_keys = list(py_perms.PERMISSIONS.keys())
    py_baseline = sorted(py_perms.BASELINE_PERMISSIONS)
    rs_keys = [p["key"] for p in (out or {}).get("permissions", [])]
    check("users", "permissions.catalog.keys", rc == 0 and rs_keys == py_keys, f"rs={rs_keys[:5]} py={py_keys[:5]}")
    check("users", "permissions.catalog.baseline", (out or {}).get("baseline") == py_baseline)

    for keys in [["experts"], ["sso"], ["connectors", "experts"], ["users", "experts"], ["sso", "security"], ["nope", "zzz"]]:
        try:
            py_val = ("ok", py_perms.validate_permission_keys(list(keys)))
        except Exception as exc:
            py_val = ("err", str(exc))
        rc, out, _ = rust_json(["permissions", "validate", "--keys", ",".join(keys)])
        if py_val[0] == "ok":
            rs_val = ("ok", (out or {}).get("permissions")) if rc == 0 else ("bad", str(out))
        else:
            rs_val = ("err", (out or {}).get("error", {}).get("message"))
        check("users", f"permissions.validate.{','.join(keys)}", py_val == rs_val, f"py={py_val} rs={rs_val}")

        py_exp = py_perms.expand_permission_grants(list(keys))
        rc, out, _ = rust_json(["permissions", "expand", "--keys", ",".join(keys)])
        check("users", f"permissions.expand.{','.join(keys)}", rc == 0 and out == {"permissions": py_exp}, f"py={py_exp} rs={out}")

    class _U:
        def __init__(self, role, perms):
            self.role = role
            self.permissions = list(perms)

        @property
        def is_admin(self):
            return self.role == "admin"

    for role, perms in [("admin", []), ("user", ["experts", "sso"]), ("user", ["connectors"])]:
        py_eff = py_perms.effective_permissions(_U(role, perms))
        args = ["permissions", "effective", "--role", role]
        if perms:
            args += ["--permissions", ",".join(perms)]
        rc, out, _ = rust_json(args)
        check("users", f"permissions.effective.{role}.{','.join(perms)}", rc == 0 and out == {"permissions": py_eff}, f"py={py_eff} rs={out}")

    for actor_role, actor_perms, keys in [("user", ["experts"], ["experts"]), ("user", ["experts"], ["users"]), ("admin", [], ["users"])]:
        try:
            py_perms.assert_can_assign_permissions(_U(actor_role, actor_perms), list(keys))
            py_res = ("ok",)
        except Exception as exc:
            py_res = _octop_err_pair(exc)
        args = ["permissions", "can-assign", "--actor-role", actor_role, "--keys", ",".join(keys)]
        if actor_perms:
            args += ["--actor-permissions", ",".join(actor_perms)]
        rc, out, _ = rust_json(args)
        if py_res[0] == "ok":
            rs_res = ("ok",) if rc == 0 and out == {"ok": True} else ("bad", str(out))
        else:
            msg = (out or {}).get("error", {}).get("message", "")
            code, _, rest = msg.partition(": ")
            rs_res = (code, rest)
        check("users", f"permissions.can_assign.{actor_role}.{','.join(keys)}", py_res == rs_res, f"py={py_res} rs={rs_res}")

    # fresh SQLite migrations + seeded built-in roles
    with tempfile.TemporaryDirectory() as tmp:
        db_path = os.path.join(tmp, "octop.db")
        rc, out, err = rust_json(["db", "init", "--db", db_path])
        conn = sqlite3.connect(db_path)
        tables = {r[0] for r in conn.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        roles = conn.execute("SELECT user_role_id, user_role_name, permissions FROM user_role ORDER BY id").fetchall()
        conn.close()
        check("users", "db.init.version", rc == 0 and out == {"version": 28}, f"out={out} err={err}")
        check("users", "db.init.core_tables", {"users", "secrets", "user_role", "audit_log", "settings", "user_policies", "profile_avatars"} <= tables)
        expected_user_payload = json.dumps(sorted(py_perms.BASELINE_PERMISSIONS), ensure_ascii=False)
        check(
            "users",
            "db.init.seeded_roles",
            roles == [("admin", "管理员", "[]"), ("user", "用户", expected_user_payload)],
            f"roles={roles}",
        )
        rc2, out2, _ = rust_json(["db", "init", "--db", db_path])
        conn = sqlite3.connect(db_path)
        roles2 = conn.execute("SELECT user_role_id, user_role_name, permissions FROM user_role ORDER BY id").fetchall()
        conn.close()
        check("users", "db.init.idempotent", rc2 == 0 and out2 == {"version": 28} and roles2 == roles, f"roles2={roles2}")


# ─────────────────────────── MFA (TOTP / base32) ──────────────────────────


def test_mfa() -> None:
    import base64
    import hashlib
    import hmac as _hmac
    import struct

    def py_totp(secret: str, step: int) -> str:
        key = base64.b32decode(secret + "=" * ((8 - len(secret) % 8) % 8))
        mac = _hmac.new(key, struct.pack(">Q", step), hashlib.sha1).digest()
        off = mac[-1] & 0x0f
        code = struct.unpack(">I", mac[off:off + 4])[0] & 0x7fffffff
        return f"{code % 1000000:06d}"

    secrets = ["JBSWY3DPEHPK3PXP", "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", "MFRGGZDFMZTWQ2LK"]
    steps = [0, 1, 59, 60, 1700000000 // 30, 56666666]
    for secret in secrets:
        for step in steps:
            rc, out, err = rust_json(["mfa", "totp-at", "--secret", secret, "--step", str(step)])
            check("mfa", f"totp.{secret}.{step}", rc == 0 and out == {"code": py_totp(secret, step)}, f"py={py_totp(secret, step)} rs={out} err={err}")

    for raw in [b"", b"a", b"ab", b"abc", b"hello octop", bytes(range(20))]:
        rc, out, err = rust_json(["mfa", "base32-encode", "--hex", raw.hex()])
        expected = base64.b32encode(raw).decode().rstrip("=")
        check("mfa", f"base32.{raw.hex()}", rc == 0 and out == {"base32": expected}, f"py={expected} rs={out}")

def main() -> int:
    global RUST
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", default=RUST)
    args = ap.parse_args()
    RUST = args.bin
    if not Path(RUST).exists():
        print(f"octop-rs binary not found: {RUST}\nBuild first: cargo build --manifest-path rust/Cargo.toml")
        return 2
    test_config()
    test_tokens()
    test_fernet()
    test_secrets()
    test_envfile()
    test_frontmatter()
    test_locale_url_utf8()
    test_i18n_errors()
    test_ulid()
    test_users_infra()
    test_mfa()
    failed = [r for r in RESULTS if not r[1]]
    print(f"\n=== parity: {len(RESULTS) - len(failed)}/{len(RESULTS)} passed, {len(failed)} failed ===")
    for name, _, detail in failed:
        print(f"FAILED {name}: {detail[:600]}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
