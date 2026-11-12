#!/usr/bin/env python3
"""Real OpenID Connect providers for conduit's single sign-on tests, in podman (or docker).

    scripts/oidc-providers.py up zitadel|authentik DIR [--conduit URL]
    scripts/oidc-providers.py down zitadel|authentik

`up` starts the provider with its database in a pod, waits until it serves, and sets it up
through its own API: an application for conduit (confidential client, exact redirect URI),
role or group claims, and two people:

    admin   in conduit's admin role or group      -> signs in as an administrator
    nobody  in neither                            -> is refused ("no role")

It writes DIR/oidc.yaml (the `oidc:` block for admin.management, as scripts/console-demo.sh
includes it) and DIR/oidc.json (issuer, label and the people's credentials, for
console/e2e/sso.mjs). Everything here is a throwaway test setup: fixed test passwords, plain
HTTP on 127.0.0.1, development modes.
"""

import base64
import json
import os
import secrets
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request

ENGINE = shutil.which("podman") or shutil.which("docker") or "podman"
POSTGRES = "docker.io/library/postgres:17-alpine"
ZITADEL = "ghcr.io/zitadel/zitadel:v4.20.2"
AUTHENTIK = "ghcr.io/goauthentik/server:2026.8.5"
ZITADEL_PORT = 18080
AUTHENTIK_PORT = 19000
PEOPLE_PASSWORD = "Conduit-Test-Passw0rd!"


def run(*args, check=True, quiet=False):
    r = subprocess.run([ENGINE, *args], capture_output=True, text=True)
    if check and r.returncode != 0:
        sys.exit(f"{ENGINE} {' '.join(args)}: {r.stderr.strip()}")
    if not quiet and r.stdout.strip():
        print(r.stdout.strip()[:200])
    return r


def api(method, url, token=None, body=None, host=None, ok=(200, 201, 204)):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header("Accept", "application/json")
    if data is not None:
        req.add_header("Content-Type", "application/json")
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    if host:
        req.add_header("Host", host)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            text = r.read().decode()
            return json.loads(text) if text else {}
    except urllib.error.HTTPError as e:
        if e.code in ok:
            return {}
        sys.exit(f"{method} {url}: {e.code} {e.read().decode()[:500]}")


def wait_db(container, user):
    for _ in range(60):
        if run("exec", container, "pg_isready", "-U", user, check=False, quiet=True).returncode == 0:
            return
        time.sleep(1)
    sys.exit(f"{container}: PostgreSQL did not become ready")


def wait(url, what, timeout=300, host=None, container=None):
    end = time.time() + timeout
    while time.time() < end:
        if container:
            state = run("inspect", "--format", "{{.State.Status}}", container, check=False, quiet=True).stdout.strip()
            if state == "exited":
                logs = run("logs", "--tail", "20", container, check=False, quiet=True)
                sys.exit(f"{what} exited:\n{logs.stdout}{logs.stderr}")
        try:
            req = urllib.request.Request(url)
            if host:
                req.add_header("Host", host)
            with urllib.request.urlopen(req, timeout=5) as r:
                if r.status == 200:
                    return
        except Exception:
            pass
        time.sleep(2)
    sys.exit(f"{what} did not come up within {timeout}s ({url})")


def down(name):
    run("pod", "rm", "--force", "--ignore", f"conduit-{name}", check=False, quiet=True)
    run("volume", "rm", "--force", f"conduit-{name}-pat", check=False, quiet=True)


def write(dirname, fragment, info):
    os.makedirs(dirname, exist_ok=True)
    with open(os.path.join(dirname, "oidc.yaml"), "w") as f:
        f.write(fragment)
    with open(os.path.join(dirname, "oidc.json"), "w") as f:
        json.dump(info, f, indent=1)
    print(f"wrote {dirname}/oidc.yaml and oidc.json")


# -----------------------------------------------------------------------------------------
# ZITADEL: roles of a project, asserted into the ID token
# (claim urn:zitadel:iam:org:project:roles, an object keyed by role).


def zitadel(dirname, conduit):
    down("zitadel")
    pod = "conduit-zitadel"
    run("pod", "create", "--name", pod, "-p", f"127.0.0.1:{ZITADEL_PORT}:8080")
    run("volume", "create", "conduit-zitadel-pat", quiet=True)
    db_pw = secrets.token_hex(12)
    run("run", "-d", "--pod", pod, "--name", f"{pod}-db", "-e", f"POSTGRES_PASSWORD={db_pw}", POSTGRES, quiet=True)
    wait_db(f"{pod}-db", "postgres")
    env = {
        "ZITADEL_DATABASE_POSTGRES_HOST": "localhost",
        "ZITADEL_DATABASE_POSTGRES_PORT": "5432",
        "ZITADEL_DATABASE_POSTGRES_DATABASE": "zitadel",
        "ZITADEL_DATABASE_POSTGRES_USER_USERNAME": "zitadel",
        "ZITADEL_DATABASE_POSTGRES_USER_PASSWORD": secrets.token_hex(12),
        "ZITADEL_DATABASE_POSTGRES_USER_SSL_MODE": "disable",
        "ZITADEL_DATABASE_POSTGRES_ADMIN_USERNAME": "postgres",
        "ZITADEL_DATABASE_POSTGRES_ADMIN_PASSWORD": db_pw,
        "ZITADEL_DATABASE_POSTGRES_ADMIN_SSL_MODE": "disable",
        "ZITADEL_EXTERNALDOMAIN": "localhost",
        "ZITADEL_EXTERNALPORT": str(ZITADEL_PORT),
        "ZITADEL_EXTERNALSECURE": "false",
        "ZITADEL_FIRSTINSTANCE_PATPATH": "/pat/admin.pat",
        "ZITADEL_FIRSTINSTANCE_ORG_MACHINE_MACHINE_USERNAME": "conduit-setup",
        "ZITADEL_FIRSTINSTANCE_ORG_MACHINE_MACHINE_NAME": "conduit setup",
        "ZITADEL_FIRSTINSTANCE_ORG_MACHINE_PAT_EXPIRATIONDATE": "2099-01-01T00:00:00Z",
        # The server-rendered login (v1): no separate login container.
        "ZITADEL_DEFAULTINSTANCE_FEATURES_LOGINV2_REQUIRED": "false",
    }
    args = ["run", "-d", "--pod", pod, "--name", f"{pod}-app", "-v", "conduit-zitadel-pat:/pat"]
    for k, v in env.items():
        args += ["-e", f"{k}={v}"]
    # The PAT volume belongs to root; ZITADEL runs as its own user.
    args += ["--user", "0", ZITADEL, "start-from-init", "--masterkey", secrets.token_hex(16), "--tlsMode", "disabled"]
    run(*args, quiet=True)
    base = f"http://localhost:{ZITADEL_PORT}"
    wait(f"{base}/debug/ready", "ZITADEL", 300, container=f"{pod}-app")
    pat = ""
    os.makedirs(dirname, exist_ok=True)
    target = os.path.join(dirname, "zitadel-setup.pat")
    for _ in range(60):
        r = run("cp", f"{pod}-app:/pat/admin.pat", target, check=False, quiet=True)
        if r.returncode == 0 and os.path.exists(target):
            pat = open(target).read().strip()
            os.remove(target)
        if pat:
            break
        time.sleep(2)
    if not pat:
        sys.exit("ZITADEL wrote no setup token")
    m = f"{base}/management/v1"
    project = api("POST", f"{m}/projects", pat, {"name": "conduit", "projectRoleAssertion": True})["id"]
    api("POST", f"{m}/projects/{project}/roles/_bulk", pat, {"roles": [
        {"key": "conduit-admin", "displayName": "conduit admin"},
        {"key": "conduit-viewer", "displayName": "conduit viewer"},
    ]})
    app = api("POST", f"{m}/projects/{project}/apps/oidc", pat, {
        "name": "conduit",
        "redirectUris": [f"{conduit}/api/v1/auth/oidc/callback"],
        "postLogoutRedirectUris": [f"{conduit}/console/"],
        "responseTypes": ["OIDC_RESPONSE_TYPE_CODE"],
        "grantTypes": ["OIDC_GRANT_TYPE_AUTHORIZATION_CODE"],
        "appType": "OIDC_APP_TYPE_WEB",
        "authMethodType": "OIDC_AUTH_METHOD_TYPE_BASIC",
        "accessTokenType": "OIDC_TOKEN_TYPE_BEARER",
        "idTokenRoleAssertion": True,
        "idTokenUserinfoAssertion": True,
        # Plain-HTTP redirect URIs on 127.0.0.1 for the test.
        "devMode": True,
    })
    people = {}
    for name, role in (("admin", "conduit-admin"), ("nobody", None)):
        user = api("POST", f"{m}/users/human/_import", pat, {
            "userName": f"{name}-person",
            "profile": {"firstName": name.title(), "lastName": "Tester"},
            "email": {"email": f"{name}@conduit.test", "isEmailVerified": True},
            "password": PEOPLE_PASSWORD,
            "passwordChangeRequired": False,
        })["userId"]
        if role:
            api("POST", f"{m}/users/{user}/grants", pat, {"projectId": project, "roleKeys": [role]})
        people[name] = {"username": f"{name}-person", "password": PEOPLE_PASSWORD}
    issuer = base
    write(dirname, f"""    oidc:
      issuer: "{issuer}"
      client_id: "{app['clientId']}"
      client_secret: "{app['clientSecret']}"
      redirect_url: "{conduit}/api/v1/auth/oidc/callback"
      roles:
        claim: "urn:zitadel:iam:org:project:roles"
        admin: [conduit-admin]
        viewer: [conduit-viewer]
      label: ZITADEL
      provider_logout: true
""", {"provider": "zitadel", "issuer": issuer, "label": "ZITADEL", "people": people})


# -----------------------------------------------------------------------------------------
# Authentik: group membership in the `groups` claim (the profile scope).


def authentik(dirname, conduit):
    down("authentik")
    pod = "conduit-authentik"
    # Only the network is shared: server and worker keep their own /dev/shm sockets.
    run("pod", "create", "--name", pod, "--share", "net", "-p", f"127.0.0.1:{AUTHENTIK_PORT}:9000")
    db_pw = secrets.token_hex(12)
    token = secrets.token_hex(32)
    run("run", "-d", "--pod", pod, "--name", f"{pod}-db", "-e", f"POSTGRES_PASSWORD={db_pw}",
        "-e", "POSTGRES_USER=authentik", "-e", "POSTGRES_DB=authentik", POSTGRES, quiet=True)
    wait_db(f"{pod}-db", "authentik")
    env = {
        "AUTHENTIK_POSTGRESQL__HOST": "localhost",
        "AUTHENTIK_POSTGRESQL__NAME": "authentik",
        "AUTHENTIK_POSTGRESQL__USER": "authentik",
        "AUTHENTIK_POSTGRESQL__PASSWORD": db_pw,
        "AUTHENTIK_SECRET_KEY": secrets.token_hex(32),
        "AUTHENTIK_BOOTSTRAP_PASSWORD": secrets.token_hex(16),
        "AUTHENTIK_BOOTSTRAP_TOKEN": token,
        "AUTHENTIK_BOOTSTRAP_EMAIL": "akadmin@conduit.test",
        "AUTHENTIK_ERROR_REPORTING__ENABLED": "false",
        "AUTHENTIK_DISABLE_UPDATE_CHECK": "true",
        "AUTHENTIK_DISABLE_STARTUP_ANALYTICS": "true",
    }
    for role in ("server", "worker"):
        args = ["run", "-d", "--pod", pod, "--name", f"{pod}-{role}", "--shm-size", "512m"]
        listen = {}
        if role == "worker":
            # In one network namespace the worker needs ports of its own.
            listen = {"AUTHENTIK_LISTEN__HTTP": "0.0.0.0:9010", "AUTHENTIK_LISTEN__HTTPS": "0.0.0.0:9453",
                      "AUTHENTIK_LISTEN__METRICS": "0.0.0.0:9310"}
        for k, v in {**env, **listen}.items():
            args += ["-e", f"{k}={v}"]
        run(*args, AUTHENTIK, role, quiet=True)
    base = f"http://127.0.0.1:{AUTHENTIK_PORT}"
    wait(f"{base}/-/health/ready/", "authentik", 600, container=f"{pod}-server")
    a = f"{base}/api/v3"
    # The bootstrap blueprints (flows, scopes, the token) are applied by the worker.
    for _ in range(120):
        try:
            flows = api("GET", f"{a}/flows/instances/?slug=default-provider-authorization-implicit-consent", token, ok=())
            if flows.get("results"):
                break
        except SystemExit:
            pass
        time.sleep(3)
    else:
        sys.exit("authentik's default flows did not appear")
    flow = lambda slug: api("GET", f"{a}/flows/instances/?slug={slug}", token)["results"][0]["pk"]
    keys = api("GET", f"{a}/crypto/certificatekeypairs/?has_key=true&ordering=name", token)["results"]
    key = next(k["pk"] for k in keys if "Self-signed" in k["name"])
    # The worker creates the scope mappings after the flows: wait for all three.
    wanted = {f"goauthentik.io/providers/oauth2/scope-{n}" for n in ("openid", "email", "profile")}
    for _ in range(60):
        scopes = api("GET", f"{a}/propertymappings/provider/scope/?page_size=100", token)["results"]
        mappings = [s["pk"] for s in scopes if s.get("managed") in wanted]
        if len(mappings) == len(wanted):
            break
        time.sleep(2)
    else:
        sys.exit("authentik's OpenID scope mappings did not appear")
    secret = secrets.token_urlsafe(32)
    provider = api("POST", f"{a}/providers/oauth2/", token, {
        "name": "conduit",
        "authorization_flow": flow("default-provider-authorization-implicit-consent"),
        # Signing out of conduit ends the authentik session too (the provider default only
        # leaves the application).
        "invalidation_flow": flow("default-invalidation-flow"),
        "client_type": "confidential",
        "client_id": "conduit",
        "client_secret": secret,
        "grant_types": ["authorization_code"],
        "redirect_uris": [
            {"matching_mode": "strict", "url": f"{conduit}/api/v1/auth/oidc/callback"},
            {"matching_mode": "strict", "url": f"{conduit}/console/", "redirect_uri_type": "logout"},
        ],
        "signing_key": key,
        "property_mappings": mappings,
        "sub_mode": "hashed_user_id",
        "include_claims_in_id_token": True,
    })["pk"]
    api("POST", f"{a}/core/applications/", token, {"name": "conduit", "slug": "conduit", "provider": provider})
    group = api("POST", f"{a}/core/groups/", token, {"name": "conduit-admins"})["pk"]
    people = {}
    for name in ("admin", "nobody"):
        user = api("POST", f"{a}/core/users/", token, {
            "username": f"{name}-person",
            "name": f"{name.title()} Tester",
            "email": f"{name}@conduit.test",
            "is_active": True,
            "path": "users",
        })["pk"]
        api("POST", f"{a}/core/users/{user}/set_password/", token, {"password": PEOPLE_PASSWORD})
        if name == "admin":
            api("POST", f"{a}/core/groups/{group}/add_user/", token, {"pk": user})
        people[name] = {"username": f"{name}-person", "password": PEOPLE_PASSWORD}
    issuer = f"{base}/application/o/conduit/"
    write(dirname, f"""    oidc:
      issuer: "{issuer}"
      client_id: conduit
      client_secret: "{secret}"
      redirect_url: "{conduit}/api/v1/auth/oidc/callback"
      roles:
        claim: groups
        admin: [conduit-admins]
        viewer: [conduit-viewers]
      label: Authentik
      provider_logout: true
""", {"provider": "authentik", "issuer": issuer, "label": "Authentik", "people": people})


def main():
    if len(sys.argv) < 3 or sys.argv[1] not in ("up", "down") or sys.argv[2] not in ("zitadel", "authentik"):
        sys.exit(__doc__)
    cmd, name = sys.argv[1], sys.argv[2]
    if cmd == "down":
        down(name)
        return
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    conduit = "http://127.0.0.1:18490"
    if "--conduit" in sys.argv:
        conduit = sys.argv[sys.argv.index("--conduit") + 1].rstrip("/")
    (zitadel if name == "zitadel" else authentik)(sys.argv[3], conduit)


if __name__ == "__main__":
    main()
