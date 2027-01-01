#!/usr/bin/env python3
"""Genera los iconos de la interfaz (Material Design Icons, los mismos que la web y Android) y los de la
aplicación, a partir del emblema (marca/). Hace falta haber instalado las dependencias de la web:

  build-aux/icons.py

Los demás iconos de la interfaz son los del tema del sistema.
"""
import re
from pathlib import Path

DESKTOP = Path(__file__).resolve().parent.parent
WEB = DESKTOP.parent / "Web"
APP_ID = "com.jamonete.Recetas"
HEADER = '<?xml version="1.0" encoding="UTF-8"?>\n<!-- Generado por build-aux/icons.py: no editar a mano -->\n'

ICONS = {
    "recipes": "mdiBookOpenPageVariantOutline",
    "clock": "mdiClockOutline",
    "cook": "mdiChefHat",
    "difficulty": "mdiGaugeLow",
    "favorite": "mdiHeart",
    "favorite-outline": "mdiHeartOutline",
    "ingredients": "mdiFormatListChecks",
    "servings": "mdiAccountGroupOutline",
    "source": "mdiBookmarkOutline",
    "tag": "mdiTagOutline",
    "timer": "mdiTimerOutline",
    "category-appetizer": "mdiCheese",
    "category-dessert": "mdiCupcake",
    "category-drink": "mdiGlassCocktail",
    "category-first-course": "mdiPasta",
    "category-fish": "mdiFish",
    "category-meat": "mdiFoodSteak",
    "category-other": "mdiSilverwareForkKnife",
    "category-sauce": "mdiPotMix",
    "category-side-dish": "mdiCarrot",
}


def svg(size: int, view_box: str, body: str) -> str:
    return (
        f'{HEADER}<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="{view_box}">\n'
        f"{body}</svg>\n"
    )


def interface_icons() -> None:
    source = (WEB / "node_modules/@mdi/js/mdi.js").read_text()
    directory = DESKTOP / "data/resources/icons/scalable/actions"
    for name, key in ICONS.items():
        path = re.search(rf'\b{key}\s*=\s*"([^"]+)"', source).group(1)
        # El dibujo ocupa 20 de sus 24 unidades: sin ese margen queda del tamaño de los del sistema
        body = f'  <path fill="#222222" d="{path}"/>\n'
        (directory / f"recetas-{name}-symbolic.svg").write_text(svg(16, "1.5 1.5 21 21", body))


def app_icons() -> None:
    logo = (DESKTOP.parent / "marca/emblema-sencillo.svg").read_text()
    drawing = re.search(r"<svg[^>]*>\n(.*)</svg>", logo, re.S).group(1)
    hicolor = DESKTOP / "data/icons/hicolor"

    # A color, sobre la rejilla de 128 de GNOME: un círculo de 112 con el canto debajo
    body = (
        '  <circle cx="64" cy="66" r="56" fill="#7d7664"/>\n'
        f'  <g transform="translate(8 6) scale(3.5)">\n{drawing}  </g>\n'
    )
    (hicolor / f"scalable/apps/{APP_ID}.svg").write_text(svg(128, "0 0 128 128", body))

    # La versión de desarrollo, con las franjas de obra que usa GNOME
    stripes = "".join(f"M{x} 128L{x + 40} 88H{x + 50}L{x + 10} 128Z" for x in range(-40, 128, 20))
    devel = (
        f'{body}  <clipPath id="moneda"><path d="M8 88H120V128H8Z" clip-path="url(#canto)"/></clipPath>\n'
        '  <clipPath id="canto"><circle cx="64" cy="66" r="56"/></clipPath>\n'
        '  <g clip-path="url(#moneda)">\n    <path fill="#f6d32d" d="M8 88H120V128H8Z"/>\n'
        f'    <path fill="#241f31" d="{stripes}"/>\n  </g>\n'
    )
    (hicolor / f"scalable/apps/{APP_ID}.Devel.svg").write_text(svg(128, "0 0 128 128", devel))

    # En una sola tinta no hay azul para los nervios ni para separar el tallo
    shapes = []
    for attributes in re.findall(r"<path ([^>]+)/>", drawing):
        get = dict(re.findall(r'([\w-]+)="([^"]+)"', attributes)).get
        if get("stroke") == "#14388b":
            continue
        ink = (
            f'fill="none" stroke="#222222" stroke-width="{get("stroke-width")}" stroke-linecap="round"'
            if get("stroke")
            else 'fill="#222222" fill-rule="evenodd"'
        )
        shapes.append(f'  <path {ink} d="{get("d")}"/>\n')
    (hicolor / f"symbolic/apps/{APP_ID}-symbolic.svg").write_text(svg(16, "4 4 25 25.5", "".join(shapes)))


interface_icons()
app_icons()
print(f"{len(ICONS)} iconos de la interfaz y los tres de la aplicación")
