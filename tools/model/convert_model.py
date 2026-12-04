"""Convert a Mario Kart Wii course model into a Mario Kart World stage model.

usage: python3 -I tools/model/convert_model.py COURSE.brres OUT.bfres.zs FILE_NAME MODEL_NAME [ANCHOR_X ANCHOR_Y ANCHOR_Z YAW_DEG]
    [--kmp COURSE.kmp] [--romfs ROMFS] [--donor MODEL] [--material NAME] [--cutout-material NAME]

Positions go through transform.py's scale. With an anchor, the model is turned by YAW_DEG around
Y and moved so the Wii start point (KTPT, read from --kmp) lands on ANCHOR.

Every material is a copy of a material from one shipped model in ROMFS (1.8.0's by default),
because all materials share that model's shader assignment. The Wii texture goes in the albedo
sampler (_a0). Opaque materials copy --material and alpha-tested ones copy --cutout-material, which
also takes the texture's alpha as a mask (_msk0) from convert_textures.py. The default donor,
CmnObj_BridgeRailroadWL000, has both: Mt_WoodFloor_00 and Mt_CmnTex_Stage_Coaster_NetWire_00.
"""

import math
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "kmp"))

from bfres import DonorMaterials, write_bfres_zs  # noqa: E402
from brres import load_brres  # noqa: E402
from convert_textures import switch_tex_name  # noqa: E402
from transform import SCALE  # noqa: E402


def main():
    args = [a for a in sys.argv[1:]]
    opts = {
        "--kmp": None,
        "--romfs": os.path.expanduser("~/Games/MKW Dump/updates/917504/romfs"),
        "--donor": "CmnObj_BridgeRailroadWL000",
        "--material": "Mt_WoodFloor_00",
        "--cutout-material": "Mt_CmnTex_Stage_Coaster_NetWire_00",
    }
    for flag in opts:
        if flag in args:
            i = args.index(flag)
            opts[flag] = args[i + 1]
            del args[i:i + 2]
    kmp_path = opts["--kmp"]

    model = opts["--donor"]
    donor_path = os.path.join(opts["--romfs"], "Model", f"{model}.{model}_A.bfres.zs")
    donor = DonorMaterials(donor_path)
    for name in (opts["--material"], opts["--cutout-material"]):
        if name not in donor.materials:
            sys.exit(f"{donor_path} has no material {name}; it has {sorted(donor.materials)}")
    src, out, file_name, model_name = args[:4]
    anchor = [float(v) for v in args[4:8]] if len(args) >= 8 else None

    origin = (0.0, 0.0, 0.0)
    if kmp_path:
        from kmp import parse
        origin = tuple(parse(open(kmp_path, "rb").read())["KTPT"][0]["pos"])

    yaw = math.radians(anchor[3]) if anchor else 0.0
    c, s = math.cos(yaw), math.sin(yaw)

    def place(p):
        x, y, z = ((p[i] - origin[i]) * SCALE[i] for i in range(3))
        x, z = c * x + s * z, -s * x + c * z
        if anchor:
            return (x + anchor[0], y + anchor[1], z + anchor[2])
        return (x, y, z)

    def turn(n):
        x, y, z = n
        return (c * x + s * z, y, -s * x + c * z)

    brres = load_brres(src)
    parts = []
    for model in brres["models"].values():
        for k, d in enumerate(model["draws"]):
            obj = model["objects"][d["obj_id"]]
            mat = model["materials"][d["mat_id"]]
            if not obj["indices"]:
                continue
            # Some Wii materials put a baked shadow map in the first layer.
            layers = [x["name"] for x in mat["textures"]]
            tex = next((n for n in layers if "shadow" not in n), layers[0] if layers else None)
            is_cutout = bool(tex) and mat["cutout"] and brres["textures"][tex]["has_alpha"]
            textures = {}
            if tex:
                textures["_a0"] = switch_tex_name(tex)
            if is_cutout:
                textures["_msk0"] = switch_tex_name(tex, "Msk")
            parts.append({
                "name": f"{model['name']}_{k}_{obj['name']}",
                "material": f"{mat['name']}_{k}",
                "donor_material": opts["--cutout-material"] if is_cutout else opts["--material"],
                "textures": textures,
                "positions": [place(p) for p in obj["positions"]],
                "normals": [turn(n) for n in obj["normals"]],
                "uvs": obj["uvs"],
                "indices": obj["indices"],
            })
    size = write_bfres_zs(out, file_name, model_name, parts, donor)
    print(f"wrote {out}: {len(parts)} parts, {sum(len(p['positions']) for p in parts)} vertices, {size} bytes before zstd")


if __name__ == "__main__":
    main()
