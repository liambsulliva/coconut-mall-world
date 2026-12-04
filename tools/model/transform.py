"""Shared Wii-to-Switch coordinate transform for Coconut Mall.

Keep the scale and offset here so the model converter and T0's object/path converter
place geometry and objects in the same world frame.
"""

# Scale from Mario Kart Wii units to Mario Kart World metres.
# T0 measured Wii-to-Switch Moo Moo Meadows at ~0.0102-0.0134 horizontally and ~0.029 vertically.
# Coconut Mall is an indoor mall with square tiles and escalators, so we start with uniform 0.012.
SCALE = (0.012, 0.012, 0.012)

# World-space translation (metres) applied after scaling.
# Updated once Moo Moo Farm's stage AABB and Coconut Mall's bounds are aligned.
OFFSET = (0.0, 0.0, 0.0)


def wii_to_switch_pos(x, y, z, scale=SCALE, offset=OFFSET):
    return (
        x * scale[0] + offset[0],
        y * scale[1] + offset[1],
        z * scale[2] + offset[2],
    )


def wii_to_switch_normal(nx, ny, nz, scale=SCALE):
    # Inverse transpose of diagonal scale is (1/sx, 1/sy, 1/sz).
    x = nx / scale[0]
    y = ny / scale[1]
    z = nz / scale[2]
    mag = (x * x + y * y + z * z) ** 0.5
    if mag < 1e-8:
        return (0.0, 1.0, 0.0)
    return (x / mag, y / mag, z / mag)
