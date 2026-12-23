//! How a tab is split into panes: a tree of cuts, each giving its first part a share of the room.

/// Left, top, right, bottom, in pixels.
pub type Rect = (i32, i32, i32, i32);

#[derive(Clone)]
pub enum Node {
    /// A pane, by its number.
    Pane(usize),
    Cut { down: bool, share: f32, parts: Box<[Node; 2]> },
}

/// The line between the two parts of a cut.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Line {
    pub at: Rect,
    /// What the cut divides.
    pub area: Rect,
    /// The parts are one above the other.
    pub down: bool,
}

impl Node {
    /// Gives half of a pane's room to a new one, on its right or below it.
    pub fn split(&mut self, pane: usize, new: usize, down: bool) {
        match self {
            Node::Pane(p) if *p == pane => *self = Node::Cut { down, share: 0.5, parts: Box::new([Node::Pane(pane), Node::Pane(new)]) },
            Node::Pane(_) => {}
            Node::Cut { parts, .. } => parts.iter_mut().for_each(|n| n.split(pane, new, down)),
        }
    }

    /// Takes a pane out; what was beside it gets its room. The last pane stays.
    pub fn remove(&mut self, pane: usize) {
        let Node::Cut { parts, .. } = self else { return };
        match parts.iter().position(|n| matches!(n, Node::Pane(p) if *p == pane)) {
            Some(i) => *self = std::mem::replace(&mut parts[1 - i], Node::Pane(pane)),
            None => parts.iter_mut().for_each(|n| n.remove(pane)),
        }
    }

    /// Where every pane goes, and the lines between them, `gap` wide.
    pub fn lay(&self, area: Rect, gap: i32) -> (Vec<(usize, Rect)>, Vec<Line>) {
        let (mut panes, mut lines) = (Vec::new(), Vec::new());
        self.lay_into(area, gap, &mut panes, &mut lines);
        (panes, lines)
    }

    fn lay_into(&self, area: Rect, gap: i32, panes: &mut Vec<(usize, Rect)>, lines: &mut Vec<Line>) {
        match self {
            Node::Pane(p) => panes.push((*p, area)),
            Node::Cut { down, share, parts } => {
                let (l, t, r, b) = area;
                let cut = |from: i32, to: i32| from + ((to - from - gap).max(0) as f32 * share).round() as i32;
                let (first, line, second) = if *down {
                    let y = cut(t, b);
                    ((l, t, r, y), (l, y, r, y + gap), (l, y + gap, r, b))
                } else {
                    let x = cut(l, r);
                    ((l, t, x, b), (x, t, x + gap, b), (x + gap, t, r, b))
                };
                lines.push(Line { at: line, area, down: *down });
                parts[0].lay_into(first, gap, panes, lines);
                parts[1].lay_into(second, gap, panes, lines);
            }
        }
    }

    /// The share behind a line, by the line's place in what `lay` gives.
    pub fn share(&mut self, line: usize) -> Option<&mut f32> {
        fn find<'a>(node: &'a mut Node, left: &mut usize) -> Option<&'a mut f32> {
            let Node::Cut { share, parts, .. } = node else { return None };
            if *left == 0 { return Some(share) }
            *left -= 1;
            parts.iter_mut().find_map(|n| find(n, left))
        }
        find(self, &mut { line })
    }

    /// Moves the line nearest to a pane in the tree that runs the asked way; false when there is none.
    pub fn nudge(&mut self, pane: usize, across: bool, by: f32) -> bool {
        // None: the pane is not in here
        fn find(node: &mut Node, pane: usize, across: bool, by: f32) -> Option<bool> {
            match node {
                Node::Pane(p) => (*p == pane).then_some(false),
                Node::Cut { down, share, parts } => {
                    let done = parts.iter_mut().find_map(|n| find(n, pane, across, by))?;
                    if !done && *down == across { *share = keep(*share + by) }
                    Some(done || *down == across)
                }
            }
        }
        find(self, pane, across, by) == Some(true)
    }
}

/// Neither part disappears.
pub fn keep(share: f32) -> f32 {
    share.clamp(0.1, 0.9)
}

/// The pane next to one, a step to the side given as (x, y): the nearest, then the one most level with it.
pub fn beside(panes: &[(usize, Rect)], from: usize, (dx, dy): (i32, i32)) -> Option<usize> {
    let (_, me) = *panes.iter().find(|p| p.0 == from)?;
    let level = |r: Rect| if dx != 0 { (r.1 + r.3 - me.1 - me.3).abs() } else { (r.0 + r.2 - me.0 - me.2).abs() };
    panes.iter().filter_map(|(id, r)| {
        let away = if dx > 0 { r.0 - me.2 } else if dx < 0 { me.0 - r.2 } else if dy > 0 { r.1 - me.3 } else { me.1 - r.3 };
        let facing = if dx != 0 { r.1 < me.3 && r.3 > me.1 } else { r.0 < me.2 && r.2 > me.0 };
        (*id != from && away >= 0 && facing).then_some((away, level(*r), *id))
    }).min().map(|(_, _, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitting() {
        // 1 | 2 over 3
        let mut n = Node::Pane(1);
        n.split(1, 2, false);
        n.split(2, 3, true);
        let (panes, lines) = n.lay((0, 10, 201, 111), 1);
        assert_eq!(panes, [(1, (0, 10, 100, 111)), (2, (101, 10, 201, 60)), (3, (101, 61, 201, 111))]);
        assert_eq!(lines.iter().map(|l| (l.at, l.down)).collect::<Vec<_>>(), [((100, 10, 101, 111), false), ((101, 60, 201, 61), true)]);

        assert_eq!([(1, 0), (-1, 0), (0, 1), (0, -1)].map(|d| beside(&panes, 2, d)), [None, Some(1), Some(3), None]);
        assert_eq!(beside(&panes, 1, (1, 0)), Some(2));

        *n.share(1).unwrap() = 0.25;
        assert_eq!(n.lay((0, 10, 201, 111), 1).1[1].at.1, 35);
        assert!(n.share(2).is_none());
        assert!(n.nudge(3, false, -0.25) && n.lay((0, 10, 201, 111), 1).1[0].at.0 == 50);
        assert!(!n.nudge(1, true, 0.1)); // nothing above or below it
        for _ in 0..50 { n.nudge(1, false, 0.1); }
        assert_eq!(*n.share(0).unwrap(), 0.9);

        n.remove(2);
        assert_eq!(n.lay((0, 0, 11, 9), 1).0, [(1, (0, 0, 9, 9)), (3, (10, 0, 11, 9))]);
        n.remove(1);
        n.remove(3); // the last one stays
        assert_eq!(n.lay((0, 0, 11, 9), 1), (vec![(3, (0, 0, 11, 9))], vec![]));
        n.split(3, 4, false);
        n.lay((0, 0, 0, 0), 1); // a window with no room at all
    }
}
