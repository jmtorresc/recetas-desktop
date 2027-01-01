#!/usr/bin/env python3
"""Comprueba que todos los textos de la interfaz están traducidos.

xgettext se salta los que van dentro de un macro de Rust (glib::clone!, por ejemplo) sin decir nada, y se
quedarían en inglés. Aquí se buscan directamente en el código. Para arreglarlo, el texto se saca del macro."""
import re
import sys
from pathlib import Path

DESKTOP = Path(__file__).resolve().parent.parent
STRING = r'"((?:[^"\\]|\\.)*)"'


def messages(text: str) -> dict[str, bool]:
    """Los textos de un fichero de traducciones y si cada uno está traducido."""
    found = {}
    for entry in re.split(r"\n\s*\n", text):
        if entry.lstrip().startswith("#~"):
            continue
        fields = re.findall(rf'^(msg\w+(?:\[\d\])?)((?:\s*{STRING})+)', entry, re.M)
        values = {name: "".join(re.findall(STRING, value)) for name, value, _ in fields}
        translations = [value for name, value in values.items() if name.startswith("msgstr")]
        if values.get("msgid"):
            found[values["msgid"]] = all(translations) and "#, fuzzy" not in entry
    return found


listed = {line for line in (DESKTOP / "po/POTFILES.in").read_text().splitlines() if line and line[0] != "#"}
template = messages((DESKTOP / "po/recetas.pot").read_text())
spanish = messages((DESKTOP / "po/es.po").read_text())
problems = [f"po/es.po no traduce: {text}" for text in template if not spanish.get(text)]
for path in sorted((DESKTOP / "src").rglob("*.rs")):
    code = path.read_text()
    name = str(path.relative_to(DESKTOP))
    used = re.findall(rf"\bn?gettext\(\s*{STRING}", code)
    used += [text for _, text in re.findall(rf"\bpgettext\(\s*{STRING},\s*{STRING}", code)]
    if used and name not in listed:
        problems.append(f"falta en po/POTFILES.in: {name}")
    problems += [f"{name}: no está en po/recetas.pot: {text}" for text in used if text not in template]
if problems:
    sys.exit("\n".join(problems) + "\n(plantilla: meson compile -C _build recetas-pot; después, recetas-update-po)")
print(f"{len(template)} textos, todos traducidos")
