"""Regenerate the 9^4 DeviceCMYK paint samples with PyMuPDF 1.28.2."""
from itertools import product
from pathlib import Path

import pymupdf as pdf

samples = bytes(round(x * 255 / 8) for point in product(range(9), repeat=4) for x in point)
inks = pdf.Pixmap(pdf.csCMYK, 81, 81, samples, False)
rgb = pdf.Pixmap(pdf.csRGB, inks)
(Path(__file__).resolve().parents[1] / "src/pdf/cmyk.bin").write_bytes(rgb.samples)
