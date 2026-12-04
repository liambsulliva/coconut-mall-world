//! Nintendo `nn::util::ResDic` (`_DIC`) Patricia trie for Switch BFRES and BNTX.
//!
//! Each node is 16 bytes: i32 ref bit (-1 for the root), u16 left child (bit 0), u16 right
//! child (bit 1), u64 offset of a u16-length-prefixed name. Bits count from the last byte of
//! the name, least significant bit first.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub ref_bit: i32,
    pub left: u16,
    pub right: u16,
    pub name: String,
}

fn bit(name: &[u8], idx: i32) -> bool {
    let byte = (idx >> 3) as usize;
    byte < name.len() && (name[name.len() - 1 - byte] >> (idx & 7)) & 1 == 1
}

fn first_diff_bit(a: &[u8], b: &[u8]) -> Option<i32> {
    let byte_at = |s: &[u8], i: usize| if i < s.len() { s[s.len() - 1 - i] } else { 0 };
    (0..a.len().max(b.len())).find_map(|i| {
        let diff = byte_at(a, i) ^ byte_at(b, i);
        (diff != 0).then(|| ((i as i32) << 3) | diff.trailing_zeros() as i32)
    })
}

fn walk(nodes: &[Node], name: &[u8], stop_at: Option<i32>) -> (usize, usize) {
    let mut parent = 0;
    let mut cur = nodes[0].left as usize;
    while nodes[cur].ref_bit > nodes[parent].ref_bit && stop_at.is_none_or(|s| nodes[cur].ref_bit < s) {
        parent = cur;
        cur = if bit(name, nodes[cur].ref_bit) { nodes[cur].right } else { nodes[cur].left } as usize;
    }
    (parent, cur)
}

/// Nodes for `names`, root first, with the names at indices 1..=N in input order.
pub fn build<S: AsRef<str>>(names: &[S]) -> Result<Vec<Node>, String> {
    let mut nodes = vec![Node { ref_bit: -1, left: 0, right: 0, name: String::new() }];
    for raw in names {
        let name = raw.as_ref().as_bytes();
        let new = nodes.len() as u16;
        let (_, cur) = walk(&nodes, name, None);
        let diff = first_diff_bit(nodes[cur].name.as_bytes(), name)
            .ok_or_else(|| format!("duplicate ResDic key {:?}", raw.as_ref()))?;
        let (parent, cur) = walk(&nodes, name, Some(diff));
        let cur = cur as u16;
        let (left, right) = if bit(name, diff) { (cur, new) } else { (new, cur) };
        nodes.push(Node { ref_bit: diff, left, right, name: raw.as_ref().to_owned() });
        if parent == 0 {
            nodes[0].left = new;
        } else if bit(name, nodes[parent].ref_bit) {
            nodes[parent].right = new;
        } else {
            nodes[parent].left = new;
        }
    }
    Ok(nodes)
}

/// The node index `key` resolves to, or None.
#[cfg(test)]
pub fn lookup(nodes: &[Node], key: &str) -> Option<usize> {
    let (_, cur) = walk(nodes, key.as_bytes(), None);
    (cur != 0 && nodes[cur].name == key).then_some(cur)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups_resolve_to_insert_order() {
        let names = ["_a0", "_n0", "bake_shadow0", "bake_light0", "bake_light1", "mix0", "Stage_CoconutMall_sh_road_Alb"];
        let nodes = build(&names).unwrap();
        assert_eq!(nodes.len(), names.len() + 1);
        for (i, n) in names.iter().enumerate() {
            assert_eq!(lookup(&nodes, n), Some(i + 1), "{n}");
        }
        assert_eq!(lookup(&nodes, "missing"), None);
        assert!(build(&["a", "a"]).is_err());
    }

    #[test]
    fn matches_shipped_attribute_dic() {
        let nodes = build(&["_p0", "_n0", "_t0", "_u0", "_u1"]).unwrap();
        let got: Vec<_> = nodes.iter().map(|n| (n.ref_bit, n.left, n.right)).collect();
        assert_eq!(got, [(-1, 5, 0), (4, 0, 4), (9, 3, 2), (10, 1, 3), (8, 2, 4), (0, 1, 5)]);
    }
}
