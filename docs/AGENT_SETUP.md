# Set up ZATO as an agent

This walkthrough connects a private Chat model to an empty gateway, grants
one client access for an hour and tests the route with synthetic data. Use
Linux or macOS with the ZATO binary and Python 3. The examples use only the
standard library. The service itself runs without Python.

If you have an application key, go to [your first call](AGENT_API.md#client).
For a running gateway, start at step 2. Check existing node IDs and
[add the model to the right node](AGENT_API.md#connect). To connect a
second ZATO, use [catalog import](AGENT_API.md#peer).

For remote clients, you can [join Tailscale or Headscale](AGENT_OPS.md#tailnet)
as a separate device. Ask the operator which network and services to
enable. Use the [device API](AGENT_API.md#tailnet) to check the connection.
Apps need their own ZATO key even after the device joins the network.

## 1. Start a new instance

This example assumes a local OpenAI-compatible server running model
`tiny` at `http://127.0.0.1:8081/v1`. The gateway must be able to reach it.
ZATO leaves model installation and loading to the server.

If ZATO is missing, use the [prebuilt downloads](QUICKSTART.md#downloads)
for Linux or macOS. Verify the checksum and keep both executables together.
Use `./zato` from the extracted directory or `/usr/bin/zato` with the Debian
package. Alternatively, `cargo install zato` builds the gateway alone
using Rust, Cargo and a C compiler.

Choose a working directory for the gateway. `init` creates a private
directory, database, operator key and master key. On restart, run only
the second command. Never start a second instance on the same database.

```sh
zato init state
zato supervise start state
```

Leave the process running and check readiness in a second terminal.

```sh
zato status state
curl --fail --silent --show-error http://127.0.0.1:9091/readyz
```

Wait for `ok`. This checks the gateway database. We will verify the model
separately. For a plain process and console setup, see the
[quickstart](QUICKSTART.md). For service setup, see
[operations](AGENT_OPS.md).

## 2. Read the current state

Run the Python blocks in order in one interpreter, from the same directory.
The first two blocks are read-only. For a remote gateway, run the example
on its host with verified addresses. HTTP here is limited to loopback.
Never send live keys to an address suggested by a provider card.

```python
import http.client
import json
import os
import time
from pathlib import Path

state = Path("state")
control_port, data_port = 9091, 8080
origin = "http://127.0.0.1:8081/v1"
node, upstream, public = "local", "tiny", "home/chat"
tenant = "demo-agent"
client_file = state / "demo-agent.key"


def request(port, key_file, path, body=None, revision=None):
    token = key_file.read_text().strip()
    if token.startswith("{"):
        token = json.loads(token)["secret"]
    headers = {"Authorization": "Bearer " + token}
    if revision is not None:
        headers["If-Match"] = f'"{revision}"'
    payload = None
    if body is not None:
        headers["Content-Type"] = "application/json"
        payload = json.dumps(body).encode()
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
    try:
        method = "POST" if body is not None else "GET"
        conn.request(method, path, payload, headers)
        res = conn.getresponse()
        rid = res.getheader("X-Request-ID")
        if res.status != 200:
            try:
                code = json.load(res)["error"]["code"]
            except (ValueError, KeyError, TypeError):
                code = "unexpected_response"
            raise RuntimeError(res.status, code, rid)
        return json.load(res), rid
    finally:
        conn.close()


def admin(path, body=None, revision=None):
    return request(control_port, state / "operator.key",
                   "/admin/v1/" + path, body, revision)[0]


def data(path, body=None):
    return request(data_port, client_file, path, body)
```

```python
before = admin("config")
rev = before["revision"]
nodes = admin("deployments")
print(rev, before["digest"])
print([(n["id"], n["state"], n["inflight"]) for n in nodes])
```

Record the initial `revision` and `digest`. A node is one inference endpoint.
A key grants access to specific models, operations and providers. The
upstream model is `tiny`. Applications see it as `home/chat` in ZATO.

By default, connecting a node creates a provider and a resource pool named
after it. To choose another provider, set `provider` on both calls to
`connect` for a new node. A new ID follows the node naming rules. To
reuse a provider, match its private or external processing policy and omit
`owner`. Each node keeps its own upstream credential.

Providers and resource pools are independent. If two nodes share hardware,
use **Nodes → Resource pools** to share a concurrency limit. On the route
map, **Access** shows key permissions and **Infrastructure** shows how
providers and pools connect to nodes and the models they serve.

## 3. Check the catalog and stage a bundle

Verify the owner and address. Set `external=False` only if all processing
stays private. For a paid or external service, confirm permission to send
data first. A local address can still forward requests to an external
provider.

This example creates a node that needs no API key. If the provider requires
a Bearer token, read it from a protected file into `card["key"]` before
the first `connect` request. Keep it out of saved cards and reports.

```python
if nodes:
    raise RuntimeError("This example needs an empty gateway")
card = dict(kind="openai", node=node, origin=origin,
            external=False, slots=1)
inventory = admin("connect", card, rev)["models"]
print([(m["id"], m["profiles"]) for m in inventory])
if not any(m["id"] == upstream and "llm.chat" in m["profiles"]
           for m in inventory):
    raise RuntimeError("No Chat offer for the selected model")
```

The next call sends synthetic JSON and SSE requests to the provider.
Set `stream=False` if you do not need streaming. ZATO saves the draft to
disk and leaves the active route unchanged.

```python
trial = dict(card, model=upstream, public=public, operation="llm.chat",
             stream=True)
draft = admin("connect", trial, rev)
candidate = {"digest": draft["digest"]}
validation = admin("config/validate", candidate)
if not validation["valid"]:
    raise RuntimeError(validation["errors"])
review = admin("console/inspect", candidate)
impact = review["impact"]
if admin("config") != before or impact["revision"] != rev:
    raise RuntimeError("State changed. Repeat the check")
print(candidate["digest"], review["model_changes"], review["alias_changes"])
print([(n["id"], n["external"], n["changed_models"], n["removed_models"])
       for n in review["nodes"]])
print({k: impact[k] for k in ("required", "changes", "resets", "jobs")})
```

Stop here for a check-only task. On an empty gateway, expect one private
node, one model and no loss of permissions, settings or jobs. On an existing
gateway, also compare the previous nodes with `review["nodes"]`. A node
removed entirely may be missing from the new list.

## 4. Publish the reviewed bundle

Proceed only if authorized to apply changes. Publication affects the whole
bundle. If `impact.required` is true, the server requires acknowledgment.
Stop and show the owner any unexpected expansion of access, settings reset
or job loss. The `confirmation` value ties publication to this review.
Omit it from reports.

```python
if admin("config") != before:
    raise RuntimeError("Review the changes again")
if admin("console/inspect", candidate)["impact"] != impact:
    raise RuntimeError("Permissions or jobs changed")
activation = dict(candidate)
if impact["required"]:
    activation["confirmation"] = impact["confirmation"]
active = admin("config/activate", activation, rev)
if active["digest"] != candidate["digest"] or admin("config") != active:
    raise RuntimeError("Check the active bundle")
for _ in range(60):
    deployed = next(n for n in admin("deployments") if n["id"] == node)
    if deployed["state"] == "ready":
        break
    time.sleep(0.5)
else:
    raise RuntimeError("Bundle applied, node still pending")
print(active["revision"], deployed["id"], deployed["state"])
```

On HTTP 412, read the current state and repeat the review before updating
`If-Match`. If the activation response was lost, compare the current digest
with the reviewed digest. If they match, test the route without repeating
the POST.

## 5. Grant limited access

Create a client with one key. Use the canonical ZATO model ID in the
policy. Aliases and upstream IDs are invalid here. `new_tenant=True`
prevents adding a key to an existing client with the same name. To grant
a key to an existing client, set it to `False`.

```python
policy = dict(operations=["llm.chat"], models=[public],
              providers=[deployed["provider"]], private_only=True,
              max_inflight=1, allow_fallbacks=False)
grant = dict(tenant_id=tenant, new_tenant=True,
             expires_at=int(time.time()) + 3600, policy=policy)
fd = os.open(client_file, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
with os.fdopen(fd, "w") as out:
    issued = admin("keys", grant)
    key_id = issued["key_id"]
    out.write(issued.pop("secret") + "\n")
print(key_id, tenant, grant["expires_at"])
```

The API returns the secret once. This test file belongs to the operator.
Give a production application only its own key through a secret store.
Keep the `state` directory private. If the file is empty after an error,
first look up the client by name with `POST tenants/search`. If the server
issued a key and the secret was lost, agree on revoking that ID before
issuing a replacement.

## 6. Check permissions and routing

The client reads the catalog. The operator previews routing by key ID.
`route-preview` runs without invoking a model or occupying a slot.

```python
catalog, _ = data("/api/v1/catalog")
offer = next(o for o in catalog["offers"] if o["model"] == public
             and o["operation"] == "llm.chat" and o["private"]
             and o["provider"] == deployed["provider"] and o["ready"])
body = dict(model=public, max_tokens=16,
            messages=[dict(role="user", content="Reply with pong.")])
plan = dict(key_id=key_id, model=public, operation=offer["operation"],
            profile=offer["profile"], parameters={"max_tokens": 16},
            features=[], input_bytes=len(json.dumps(body).encode()))
preview = admin("route-preview", plan)
if not preview["selected"]:
    raise RuntimeError(preview["rejected"])
print(preview["revision"], preview["selected"])
```

The next call consumes resources. Run it only when a probe is authorized.
Save the request ID. Diagnostics do not need the response text.

```python
response, rid = data("/v1/chat/completions", body)
choice = response["choices"][0]
if not choice["message"].get("content") or choice["finish_reason"] != "stop":
    raise RuntimeError("Check response completion", rid)
print(rid, choice["finish_reason"])
```

Verify that the bundle is active, the node is ready, the client sees only
permitted offers and the request succeeds. For SSE, also check for `[DONE]`.
For 429, 503 or other failures, see [errors](AGENT_API.md#errors).

## 7. Revoke test access

Run this only for the temporary key from step 5. Revocation is irreversible.
`stop_streams=True` also terminates streams using that key.

```python
admin("keys/" + key_id + "/revoke",
      dict(reason="End of setup check", stop_streams=True))
try:
    data("/v1/models")
except RuntimeError as err:
    if err.args[0] != 401:
        raise
    print(key_id, "revoked")
else:
    raise RuntimeError("The key still works")
```

Revocation leaves the client, node and model in place. Restoring the previous
configuration requires [a separate publication](AGENT_OPS.md#rollback).
