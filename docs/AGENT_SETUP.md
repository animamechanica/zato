# Настройка ZATO агентом

Цель примера — подключить один частный Chat к пустому шлюзу, выдать
клиенту доступ на час и проверить маршрут без рабочих данных. Подходит
для Linux и macOS. Нужны бинарник ZATO и Python 3 со стандартной библиотекой.
Для самой службы Python не нужен.

Если уже есть ключ приложения, переходи к [вызову](AGENT_API.md#client).
Для действующего шлюза начни с шага 2. Сверь ID существующих узлов
и [добавляй модель к нужному узлу](AGENT_API.md#connect). Для другого
ZATO используй [импорт](AGENT_API.md#peer).

## 1. Запуск новой установки

Пример предполагает локальный OpenAI-совместимый сервер с моделью
`tiny` по адресу `http://127.0.0.1:8081/v1`. ZATO не устанавливает
и не загружает модель. Адрес должен быть доступен с машины шлюза.

Выполни из каталога с бинарником. `init` создаёт новый закрытый каталог,
БД, ключ оператора и мастер-ключ. Повторный запуск требует только второй
команды. Не запускай второй экземпляр для той же БД.

```sh
./zato init state
./zato supervise start state
```

Оставь процесс запущенным. Во втором терминале проверь доступность.

```sh
./zato status state
curl --fail --silent --show-error http://127.0.0.1:9091/readyz
```

Жди `ok`. Это проверка БД шлюза. Доступность модели проверим отдельно.
Для запуска обычным процессом и настройки через консоль см.
[первый запуск](QUICKSTART.md). Для службы см. [эксплуатацию](AGENT_OPS.md).

## 2. Прочитать состояние

Блоки Python ниже выполняй по одному в одном процессе из того же каталога.
Первые два блока только читают данные. Для удалённой системы запускай
пример на хосте шлюза с проверенными адресами. Здесь HTTP ограничен
loopback. Не отправляй рабочие ключи на адрес из карточки провайдера.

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

Запиши исходные `revision` и `digest`. Узел — один адрес исполнения.
Провайдер — граница прав клиента. У созданного здесь узла оба ID равны
`local`. В существующей конфигурации они могут различаться. `tiny` —
имя у провайдера, `home/chat` — имя в ZATO, видимое приложению.

## 3. Сверить каталог и подготовить пакет

Проверь владельца и адрес. `external=False` означает, что вся обработка
останется частной. Для платного или внешнего сервиса сначала выясни,
разрешена ли передача данных. Нельзя объявить внешний узел частным,
даже если его адрес локальный.

Этот пример рассчитан на новый узел без ключа. Если провайдер требует
Bearer, добавь `card["key"]` из защищённого файла до первого `connect`.
Не включай секрет в карточку на диске или в отчёт.

```python
if nodes:
    raise RuntimeError("Пример рассчитан на пустой шлюз")
card = dict(kind="openai", node=node, origin=origin,
            external=False, slots=1)
inventory = admin("connect", card, rev)["models"]
print([(m["id"], m["profiles"]) for m in inventory])
if not any(m["id"] == upstream and "llm.chat" in m["profiles"]
           for m in inventory):
    raise RuntimeError("Нет предложения Chat для выбранной модели")
```

Следующий вызов отправит провайдеру синтетические запросы JSON и SSE.
Если потоковый режим не нужен, укажи `stream=False`. Черновик сохраняется
на диске. Рабочий маршрут пока не меняется.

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
    raise RuntimeError("Состояние изменилось. Повтори проверку")
print(candidate["digest"], review["model_changes"], review["alias_changes"])
print([(n["id"], n["external"], n["changed_models"], n["removed_models"])
       for n in review["nodes"]])
print({k: impact[k] for k in ("required", "changes", "resets", "jobs")})
```

При поручении «только проверить» остановись здесь. На пустом шлюзе ожидай
один частный узел, одну модель и отсутствие потерь прав, настроек и заданий.
На рабочем шлюзе сравни также старый перечень узлов с `review["nodes"]`.
Удалённый целиком узел может отсутствовать в новом списке.

## 4. Опубликовать проверенный пакет

Выполняй только в рамках поручения на применение. Публикуется весь пакет.
`impact.required` сообщает, что сервер требует подтверждение последствий.
При неожиданном расширении доступа, сбросе настроек или потере заданий
остановись и покажи владельцу последствия. Значение `confirmation`
связывает публикацию с конкретным просмотром. Не выводи его в отчёт.

```python
if admin("config") != before:
    raise RuntimeError("Нужен новый просмотр изменений")
if admin("console/inspect", candidate)["impact"] != impact:
    raise RuntimeError("Изменились права или задания")
activation = dict(candidate)
if impact["required"]:
    activation["confirmation"] = impact["confirmation"]
active = admin("config/activate", activation, rev)
if active["digest"] != candidate["digest"] or admin("config") != active:
    raise RuntimeError("Сверь активный пакет")
for _ in range(60):
    deployed = next(n for n in admin("deployments") if n["id"] == node)
    if deployed["state"] == "ready":
        break
    time.sleep(0.5)
else:
    raise RuntimeError("Пакет применён, узел пока не готов")
print(active["revision"], deployed["id"], deployed["state"])
```

При HTTP 412 вернись к чтению состояния. Не меняй только заголовок
`If-Match`. Если потерялся ответ активации, сравни текущий digest
с проверенным. Если они совпали, проверь маршрут без повторного POST.

## 5. Выдать ограниченный доступ

Пример создаёт нового клиента с одним ключом. Имя модели в политике —
канонический ID в ZATO. Псевдоним или имя у провайдера здесь не подходят.
`new_tenant=True` защищает от случайного добавления ключа одноимённому
клиенту. Выдача для существующего клиента требует `False`.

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

Секрет возвращается один раз. Файл принадлежит оператору на тестовом
хосте. Рабочему приложению передай только его ключ через хранилище
секретов. Не передавай каталог `state`. Если файл пуст после ошибки,
сначала проверь `POST tenants/search` по имени клиента. Если ключ выдан,
но секрет потерян, согласуй отзыв этого ID перед новой выдачей.

## 6. Проверить права и маршрут

Сначала клиент читает каталог. Оператор проверяет решение маршрутизатора
по ID ключа. `route-preview` не запускает модель и не занимает слот.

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

Последний вызов расходует ресурсы. Используй его, когда разрешена проба.
Сохраняй ID запроса. Для диагностики не нужен текст ответа.

```python
response, rid = data("/v1/chat/completions", body)
choice = response["choices"][0]
if not choice["message"].get("content") or choice["finish_reason"] != "stop":
    raise RuntimeError("Проверь завершение ответа", rid)
print(rid, choice["finish_reason"])
```

Готово, если пакет активен, узел готов, клиент видит только разрешённые
предложения и выполняет запрос. Для SSE дополнительно проверь `[DONE]`.
Если приходит 429, 503 или другой отказ, см. [ошибки](AGENT_API.md#errors).

## 7. Убрать тестовый доступ

Только для выданного в шаге 5 временного ключа. Отзыв необратим.
`stop_streams=True` также остановит его текущие потоки.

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
    raise RuntimeError("Ключ всё ещё работает")
```

Отзыв сохраняет клиента, подключённый узел и модель. Вернуть предыдущую
конфигурацию можно [отдельной публикацией](AGENT_OPS.md#rollback).
