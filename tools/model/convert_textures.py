"""Convert Wii BRRES TEX0 textures to Switch 2 (Ounc) BNTX .bntx.zs files.

usage: python3 -I tools/model/convert_textures.py <out_mod_dir> <brres1> [brres2 ...]

Writes <out_mod_dir>/Tex/Stage_CoconutMall_<name>_Alb.bntx.zs for each unique TEX0
texture and <out_mod_dir>/Tex/manifest.json mapping Wii names to Switch texture names. A texture
with alpha also gets a _Msk texture holding that alpha, for alpha-tested (cutout) materials.
"""

import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from bntx import write_bntx_zs
from brres import load_brres_textures


def switch_tex_name(wii_name, kind="Alb"):
    safe = re.sub(r"[^A-Za-z0-9_]", "_", wii_name)
    return f"Stage_CoconutMall_{safe}_{kind}"


def main():
    if len(sys.argv) < 3:
        sys.exit("usage: python3 -I tools/model/convert_textures.py <out_mod_dir> <brres...>")
    out_dir = sys.argv[1]
    brres_paths = sys.argv[2:]
    tex_dir = os.path.join(out_dir, "Tex")
    os.makedirs(tex_dir, exist_ok=True)

    manifest = {}
    total_raw = 0
    for bp in brres_paths:
        textures = load_brres_textures(bp)
        for wii_name, tex in sorted(textures.items()):
            if wii_name in manifest:
                continue
            sw_name = switch_tex_name(wii_name)
            out_path = os.path.join(tex_dir, f"{sw_name}.bntx.zs")
            raw_size = write_bntx_zs(
                out_path,
                sw_name,
                tex["width"],
                tex["height"],
                tex["rgba"],
                srgb=True,
                has_alpha=tex["has_alpha"],
            )
            total_raw += raw_size
            if tex["has_alpha"]:
                alpha = tex["rgba"][3::4]
                mask = bytes(a for a in alpha for _ in range(4))
                mask_name = switch_tex_name(wii_name, "Msk")
                total_raw += write_bntx_zs(
                    os.path.join(tex_dir, f"{mask_name}.bntx.zs"),
                    mask_name,
                    tex["width"],
                    tex["height"],
                    mask,
                    srgb=False,
                    has_alpha=False,
                )
            manifest[wii_name] = {
                "switch_name": sw_name,
                "file": f"Tex/{sw_name}.bntx.zs",
                "width": tex["width"],
                "height": tex["height"],
                "has_alpha": tex["has_alpha"],
                "raw_bytes": raw_size,
                "source": os.path.basename(bp),
            }

    manifest_path = os.path.join(tex_dir, "manifest.json")
    with open(manifest_path, "w") as fh:
        json.dump(manifest, fh, indent=2, sort_keys=True)
    print(f"Wrote {len(manifest)} BNTX textures ({total_raw} raw bytes) to {tex_dir}")


if __name__ == "__main__":
    main()
