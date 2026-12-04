"""Compare Moo Moo Meadows' Wii enemy route with its Mario Kart World lap path, to find the
scale and offset Nintendo used when porting it."""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
from kmp import parse, extents  # noqa: E402

sys.path.insert(0, sys.argv[3])
from byml import Byml, load  # noqa: E402

wii = parse(open(sys.argv[1], "rb").read())
course = Byml(load(sys.argv[2])).root()
lap = [p["Translation"] for r in course["Rails"] if r["Name"] == "LapPathGraph" for p in r["Points"]]
route = [p["Translation"] for r in course["Rails"] if r["Name"] == "RoutePathGraph" for p in r["Points"]]
we = extents([p["pos"] for p in wii["ENPT"]])
se = extents(route or lap)
print("wii ENPT", we)
print("switch route", se)
for i, axis in enumerate("xyz"):
    w = we["max"][i] - we["min"][i]
    s = se["max"][i] - se["min"][i]
    print(axis, "wii span", round(w, 1), "switch span", round(s, 2), "ratio", round(s / w, 5) if w else None)
print("wii start", wii["KTPT"][0]["pos"], wii["KTPT"][0]["rot"])
starts = [a for a in course["Actors"] if a["Name"] == "StartPosition"]
print("switch starts", len(starts), starts[0]["Translate"], starts[0]["Rotate"])
