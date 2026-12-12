"""Model forms against one temporary loopback gateway and adapter."""
import argparse
import json
from pathlib import Path
import tempfile

import decisions
import images
import job_fixture as music
from core import CONSOLE, call, gateway, issue
from forms import run_browser


def operations(registry, routes, bindings):
    for add in (music.music, images.images, decisions.decisions):
        add(registry, routes, bindings)


class Applications(music.Adapter):
    def do_POST(self):
        if self.path == "/engine/image":
            return images.Images.do_POST(self)
        if self.path in decisions.PROFILES:
            native = self.path == decisions.NATIVE
            kind = "team" if native else ("urgency" if self.server.scored else "refund")
            if not native:
                self.server.scored = True
            answer = decisions.ANSWERS[kind]
            reply = dict(decisions.REPLY, answers={"answer": answer})
            if native:
                reply["provenance"] = decisions.PROVENANCE
            self.server.reply = reply
            return decisions.Decisions.do_POST(self)
        if self.path == music.SUBMIT and len(self.server.jobs) == 1:
            self.server.mode = "lost"
        return super().do_POST()

    def do_GET(self):
        # Refresh the first job before cancellation and finish the second.
        if self.path.startswith(music.JOBS):
            for index, job in enumerate(self.server.jobs.values()):
                if self.path == music.JOBS + job["id"] and job["status"] == "queued":
                    job["status"] = "running" if index == 0 else "succeeded"
        super().do_GET()


def check_calls(app):
    assert len(app.jobs) == len(app.submits) == 2
    for _, sent, _ in app.submits:
        assert sent == dict(model="music-internal", prompt="browser-melody",
                            duration=30, lyrics="browser-lyrics")
    first, second = app.jobs.values()
    assert first["status"] == "cancelled" and second["status"] == "succeeded"
    assert ("GET", music.JOBS + second["id"] + "/result") in app.calls
    image, choice, noul, score = [row for row in app.calls if len(row) == 3]
    assert image[0] == "/engine/image"
    assert image[1]["model"] == "image-internal" and image[1]["size"] == "256x256"
    assert image[1]["response_format"] == "b64_json" and image[1]["prompt"] == "browser-image"
    for (route, _, body), path, kind in ((choice, decisions.NATIVE, "choice"),
                                         (noul, decisions.TYPED, "noul"),
                                         (score, decisions.TYPED, "score")):
        question = dict(type=kind, instructions="browser-instructions")
        if kind == "choice":
            question["criteria"] = dict.fromkeys(["technical", "billing", "fraud"])
        if kind == "score":
            question["criteria"] = ["Can wait", "Today", "Blocking"]
        assert route == path and body == dict(model=decisions.UPSTREAM, state="browser-state",
                                              questions={"answer": question})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--remote", metavar="SSH_HOST")
    parser.add_argument("--browser", choices=["chromium", "webkit"], default="chromium")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp, music.adapter(Applications) as app:
        app.scored = False
        with gateway(Path(temp), {"a": app}, extra=operations) as (data, admin, op, log):
            features = (music, images, decisions)
            key = issue(admin, op, operations=[f.OP for f in features],
                        models=[f.MODEL for f in features], providers=["a"])["secret"]
            # The runner passes its fixture payload via stdin, outside the SSH command.
            run_browser(args, admin, data, op, {"key": key}, source=Path(__file__).with_suffix(".cjs"))
            check_calls(app)
            visible = json.dumps(call(admin, CONSOLE, op)) + log.read_text()
            assert all(value not in visible for value in (op, key, "browser-", "iVBORw0KGgo"))


if __name__ == "__main__":
    main()
