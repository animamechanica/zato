"""Check static HTML, JS message calls and each bundled translation."""
from html.parser import HTMLParser
import json
from pathlib import Path
import re


ROOT = Path(__file__).resolve().parents[1]
CONSOLE = ROOT / "extensions/console"
UI = ROOT / "ui"
CYRILLIC = re.compile("[а-яА-ЯёЁ]")
MESSAGE = re.compile(r"""\bmsg\(["']([^"'\n]+)["']\)""")
MARKERS = re.compile(
    r"\{\w+\}|ZATO|UTC|SSE|URL|JSON|HTTPS?|[·…→←]|/v1|op_|WAV|KiB|MiB|"
    r"OpenAI|demo-agent|llama\.cpp|OpenTelemetry|PNG|MP3|Responses|dB|"
    r"chat/default|Tailscale|stderr|Hello|alpha|p95|p50|Reply with pong\."
)


class Copy(HTMLParser):
    def __init__(self):
        super().__init__()
        self.keys = set()

    def handle_data(self, text):
        if CYRILLIC.search(text):
            self.keys.add(text.strip())

    def handle_starttag(self, tag, attrs):
        for name, value in attrs:
            if value and name in ("title", "aria-label", "placeholder", "value"):
                self.handle_data(value)


def unique(pairs):
    result = dict(pairs)
    assert len(result) == len(pairs), "Duplicate translation key"
    return result


def main():
    copy = Copy()
    for folder in (CONSOLE, UI):
        copy.feed((folder / "index.html").read_text())
        for script in folder.glob("*.js"):
            source = script.read_text()
            copy.keys.update(MESSAGE.findall(source))
            if script.name != "i18n.js":
                assert not CYRILLIC.search(MESSAGE.sub("", source)), script
    languages = set(re.findall(r"^  (\w+):\[", (CONSOLE / "i18n.js").read_text(), re.M))
    files = {path.stem: path for path in (UI / "locales").glob("*.json")}
    assert files.keys() == languages - {"ru"}, (languages, files.keys())
    english = json.loads(files["en"].read_text())
    for lang, path in sorted(files.items()):
        labels = json.loads(path.read_text(), object_pairs_hook=unique)
        assert not copy.keys - labels.keys(), (lang, "missing", copy.keys - labels.keys())
        assert not labels.keys() - copy.keys, (lang, "unused", labels.keys() - copy.keys)
        for key, text in labels.items():
            assert isinstance(text, str) and text.strip(), (lang, key)
            # Some messages go into HTML text or double-quoted attributes.
            assert not re.search(r'[<>&"\n]', text), (lang, key, text)
            assert not CYRILLIC.search(text), (lang, key, text)
            markers = sorted(MARKERS.findall(english[key]))
            assert sorted(MARKERS.findall(text)) == markers, (lang, key, text)
    print(f"PASS {len(languages)} languages, {len(copy.keys)} messages")


if __name__ == "__main__":
    main()
