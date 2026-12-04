"""Nintendo ResDic (_DIC) Patricia trie builder for Switch BFRES/BNTX.

Each node is 16 bytes:
  i32 ref_bit   (-1 for the root node)
  u16 idx_left  (child when bit is 0)
  u16 idx_right (child when bit is 1)
  u64 name_off  (absolute offset to u16-length-prefixed UTF-8 string)
"""


def _get_bit(name_bytes, bit_idx):
    byte_idx = bit_idx >> 3
    if byte_idx >= len(name_bytes):
        return 0
    return (name_bytes[len(name_bytes) - 1 - byte_idx] >> (bit_idx & 7)) & 1


def _first_diff_bit(a, b):
    max_len = max(len(a), len(b))
    for byte_idx in range(max_len):
        ba = a[len(a) - 1 - byte_idx] if byte_idx < len(a) else 0
        bb = b[len(b) - 1 - byte_idx] if byte_idx < len(b) else 0
        diff = ba ^ bb
        if diff:
            bit = 0
            while not (diff & (1 << bit)):
                bit += 1
            return (byte_idx << 3) | bit
    return -1


def build_res_dic(names):
    """Build ResDic nodes for `names` (preserving input order as node indices 1..N).

    Returns a list of (ref_bit, idx_left, idx_right, name) tuples, starting with the root node.
    """
    # Node 0 is the root with empty name and ref_bit = -1 (0xFFFFFFFF as u32)
    nodes = [[-1, 0, 0, b""]]
    for raw_name in names:
        name = raw_name.encode("utf-8") if isinstance(raw_name, str) else raw_name
        new_idx = len(nodes)
        # Walk from root to find insertion point
        parent_idx = 0
        cur_idx = nodes[0][1]  # root's left child
        while nodes[cur_idx][0] > nodes[parent_idx][0]:
            parent_idx = cur_idx
            bit = _get_bit(name, nodes[cur_idx][0])
            cur_idx = nodes[cur_idx][2] if bit else nodes[cur_idx][1]

        diff_bit = _first_diff_bit(nodes[cur_idx][3], name)
        if diff_bit < 0:
            raise ValueError(f"Duplicate ResDic key: {raw_name!r}")

        # Walk again to find where diff_bit belongs in ascending ref_bit order
        parent_idx = 0
        cur_idx = nodes[0][1]
        while nodes[cur_idx][0] > nodes[parent_idx][0] and nodes[cur_idx][0] < diff_bit:
            parent_idx = cur_idx
            bit = _get_bit(name, nodes[cur_idx][0])
            cur_idx = nodes[cur_idx][2] if bit else nodes[cur_idx][1]

        if _get_bit(name, diff_bit):
            node = [diff_bit, cur_idx, new_idx, name]
        else:
            node = [diff_bit, new_idx, cur_idx, name]
        nodes.append(node)

        # Link parent to new_idx
        if parent_idx == 0:
            nodes[0][1] = new_idx
        else:
            if _get_bit(name, nodes[parent_idx][0]):
                nodes[parent_idx][2] = new_idx
            else:
                nodes[parent_idx][1] = new_idx

    return [(n[0], n[1], n[2], n[3].decode("utf-8")) for n in nodes]


def lookup_res_dic(nodes, key):
    """Verify lookup in a built ResDic; returns 1-based node index or None."""
    key_bytes = key.encode("utf-8") if isinstance(key, str) else key
    parent_idx = 0
    cur_idx = nodes[0][1]
    while nodes[cur_idx][0] > nodes[parent_idx][0]:
        parent_idx = cur_idx
        bit = _get_bit(key_bytes, nodes[cur_idx][0])
        cur_idx = nodes[cur_idx][2] if bit else nodes[cur_idx][1]
    if cur_idx != 0 and nodes[cur_idx][3] == key:
        return cur_idx
    return None
