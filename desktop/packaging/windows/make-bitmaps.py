#!/usr/bin/env python3
"""Gera as imagens do instalador NSIS a partir do ícone do app.

    python3 desktop/packaging/windows/make-bitmaps.py [desktop/app/icons/icon.png]

Saída (ao lado deste script, versionadas no git; rode de novo só quando o logo mudar):
  sidebar.bmp  164x314, lateral das páginas de boas-vindas e de conclusão
  header.bmp   150x57, canto do cabeçalho das outras páginas

Precisa do Pillow (pip install pillow). BMP de 24 bits, sem transparência, como o NSIS exige.
"""
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
ICON = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "desktop/app/icons/icon.png"

BG = (20, 20, 19)          # #141413, o fundo da janela do app
COPPER = (222, 140, 104)   # tom do logo
MUTED = (150, 146, 140)


def font(size: int, bold: bool = False):
    names = (["DejaVuSans-Bold.ttf", "arialbd.ttf", "segoeuib.ttf"] if bold
             else ["DejaVuSans.ttf", "arial.ttf", "segoeui.ttf"])
    for n in names:
        try:
            return ImageFont.truetype(n, size)
        except OSError:
            pass
    return ImageFont.load_default()


def paste_icon(img: Image.Image, icon: Image.Image, size: int, center: tuple[int, int]):
    ic = icon.resize((size, size), Image.LANCZOS)
    img.paste(ic, (center[0] - size // 2, center[1] - size // 2), ic)


def sidebar(icon: Image.Image) -> Image.Image:
    w, h = 164, 314
    img = Image.new("RGB", (w, h), BG)
    d = ImageDraw.Draw(img)
    # brilho acobreado suave atrás do logo
    for r in range(70, 0, -2):
        a = (70 - r) / 70
        col = tuple(int(BG[i] + (COPPER[i] - BG[i]) * 0.10 * a) for i in range(3))
        d.ellipse((w // 2 - r, 110 - r, w // 2 + r, 110 + r), fill=col)
    paste_icon(img, icon, 92, (w // 2, 110))
    f1, f2 = font(17, bold=True), font(10)
    for text, f, y, col in (("Bezra Mic", f1, 178, COPPER),
                            ("celular como microfone", f2, 204, MUTED),
                            ("e webcam do PC", f2, 218, MUTED)):
        tw = d.textlength(text, font=f)
        d.text(((w - tw) / 2, y), text, font=f, fill=col)
    d.rectangle((0, h - 4, w, h), fill=COPPER)
    return img


def header(icon: Image.Image) -> Image.Image:
    w, h = 150, 57
    img = Image.new("RGB", (w, h), (255, 255, 255))
    paste_icon(img, icon, 44, (w - 30, h // 2))
    return img


def main():
    icon = Image.open(ICON).convert("RGBA")
    sidebar(icon).save(HERE / "sidebar.bmp")
    header(icon).save(HERE / "header.bmp")
    print(f"gerados {HERE / 'sidebar.bmp'} e {HERE / 'header.bmp'} a partir de {ICON}")


if __name__ == "__main__":
    main()
