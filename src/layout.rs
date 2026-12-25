//! The split tree of one tab: which terminal sits where.

use egui::{Pos2, Rect, vec2};
use serde::{Deserialize, Serialize};

pub type PaneId = u64;
pub const GAP: f32 = 5.0;
const MIN_RATIO: f32 = 0.08;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dir {
    Row,
    Col,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
    Middle,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Node {
    Leaf(PaneId),
    Split { dir: Dir, ratio: f32, a: Box<Node>, b: Box<Node> },
}

/// A divider that can be dragged. `path` finds its split again: false is `a`, true is `b`.
#[derive(Clone, Debug, PartialEq)]
pub struct Divider {
    pub path: Vec<bool>,
    pub dir: Dir,
    pub rect: Rect,
    pub area: Rect,
}

impl Node {
    pub fn leaves(&self) -> Vec<PaneId> {
        match self {
            Node::Leaf(id) => vec![*id],
            Node::Split { a, b, .. } => {
                let mut v = a.leaves();
                v.extend(b.leaves());
                v
            }
        }
    }

    pub fn contains(&self, id: PaneId) -> bool {
        match self {
            Node::Leaf(x) => *x == id,
            Node::Split { a, b, .. } => a.contains(id) || b.contains(id),
        }
    }

    /// Puts `new` beside `target`. Returns false when `target` is not in this tree.
    pub fn insert(&mut self, target: PaneId, side: Side, new: PaneId) -> bool {
        match self {
            Node::Leaf(id) if *id == target => {
                let (old, new) = (Box::new(Node::Leaf(target)), Box::new(Node::Leaf(new)));
                let (dir, a, b) = match side {
                    Side::Left => (Dir::Row, new, old),
                    Side::Right => (Dir::Row, old, new),
                    Side::Top => (Dir::Col, new, old),
                    Side::Bottom => (Dir::Col, old, new),
                    Side::Middle => {
                        *self = *new;
                        return true;
                    }
                };
                *self = Node::Split { dir, ratio: 0.5, a, b };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { a, b, .. } => a.insert(target, side, new) || b.insert(target, side, new),
        }
    }

    /// Takes `id` out; its neighbour fills the space. None when nothing is left.
    pub fn remove(self, id: PaneId) -> Option<Node> {
        match self {
            Node::Leaf(x) => (x != id).then_some(Node::Leaf(x)),
            Node::Split { dir, ratio, a, b } => match (a.remove(id), b.remove(id)) {
                (Some(a), Some(b)) => Some(Node::Split { dir, ratio, a: Box::new(a), b: Box::new(b) }),
                (a, b) => a.or(b),
            },
        }
    }

    pub fn swap(&mut self, x: PaneId, y: PaneId) {
        match self {
            Node::Leaf(id) if *id == x => *id = y,
            Node::Leaf(id) if *id == y => *id = x,
            Node::Leaf(_) => {}
            Node::Split { a, b, .. } => {
                a.swap(x, y);
                b.swap(x, y);
            }
        }
    }

    /// Moves a terminal to an edge of another, or swaps them when dropped in the middle.
    pub fn move_to(&mut self, id: PaneId, target: PaneId, side: Side) {
        if id == target || !self.contains(id) || !self.contains(target) {
            return;
        }
        if side == Side::Middle {
            return self.swap(id, target);
        }
        if let Some(mut rest) = self.clone().remove(id) {
            rest.insert(target, side, id);
            *self = rest;
        }
    }

    pub fn arrange(&self, area: Rect) -> (Vec<(PaneId, Rect)>, Vec<Divider>) {
        let (mut panes, mut dividers) = (vec![], vec![]);
        self.arrange_into(area, &mut vec![], &mut panes, &mut dividers);
        (panes, dividers)
    }

    fn arrange_into(&self, r: Rect, path: &mut Vec<bool>, panes: &mut Vec<(PaneId, Rect)>, divs: &mut Vec<Divider>) {
        match self {
            Node::Leaf(id) => panes.push((*id, r)),
            Node::Split { dir, ratio, a, b } => {
                let (ra, rd, rb) = cut(r, *dir, *ratio);
                divs.push(Divider { path: path.clone(), dir: *dir, rect: rd, area: r });
                path.push(false);
                a.arrange_into(ra, path, panes, divs);
                *path.last_mut().unwrap() = true;
                b.arrange_into(rb, path, panes, divs);
                path.pop();
            }
        }
    }

    pub fn set_ratio(&mut self, path: &[bool], value: f32) {
        if let Node::Split { ratio, a, b, .. } = self {
            match path.split_first() {
                None => *ratio = value.clamp(MIN_RATIO, 1.0 - MIN_RATIO),
                Some((false, rest)) => a.set_ratio(rest, value),
                Some((true, rest)) => b.set_ratio(rest, value),
            }
        }
    }
}

fn cut(r: Rect, dir: Dir, ratio: f32) -> (Rect, Rect, Rect) {
    match dir {
        Dir::Row => {
            let x = (r.left() + (r.width() - GAP) * ratio).round();
            (
                Rect::from_min_max(r.min, Pos2::new(x, r.bottom())),
                Rect::from_min_size(Pos2::new(x, r.top()), vec2(GAP, r.height())),
                Rect::from_min_max(Pos2::new(x + GAP, r.top()), r.max),
            )
        }
        Dir::Col => {
            let y = (r.top() + (r.height() - GAP) * ratio).round();
            (
                Rect::from_min_max(r.min, Pos2::new(r.right(), y)),
                Rect::from_min_size(Pos2::new(r.left(), y), vec2(r.width(), GAP)),
                Rect::from_min_max(Pos2::new(r.left(), y + GAP), r.max),
            )
        }
    }
}

/// Which part of a terminal the pointer is over while dragging something onto it.
pub fn side_at(r: Rect, p: Pos2) -> Side {
    let (x, y) = ((p.x - r.left()) / r.width(), (p.y - r.top()) / r.height());
    let edges = [(x, Side::Left), (1.0 - x, Side::Right), (y, Side::Top), (1.0 - y, Side::Bottom)];
    let near = edges.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
    if near.0 < 0.3 { near.1 } else { Side::Middle }
}

pub fn half(r: Rect, side: Side) -> Rect {
    let c = r.center();
    match side {
        Side::Left => Rect::from_min_max(r.min, Pos2::new(c.x, r.bottom())),
        Side::Right => Rect::from_min_max(Pos2::new(c.x, r.top()), r.max),
        Side::Top => Rect::from_min_max(r.min, Pos2::new(r.right(), c.y)),
        Side::Bottom => Rect::from_min_max(Pos2::new(r.left(), c.y), r.max),
        Side::Middle => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(n: &Node) -> String {
        match n {
            Node::Leaf(i) => i.to_string(),
            Node::Split { dir, a, b, .. } => {
                format!("{}({},{})", if *dir == Dir::Row { "row" } else { "col" }, shape(a), shape(b))
            }
        }
    }
    fn sample() -> Node {
        let mut n = Node::Leaf(1);
        n.insert(1, Side::Right, 2);
        n.insert(2, Side::Bottom, 3);
        n
    }

    #[test]
    fn splits_nest_on_the_chosen_side() {
        let mut n = sample();
        assert_eq!(shape(&n), "row(1,col(2,3))");
        n.insert(1, Side::Left, 4);
        n.insert(3, Side::Top, 5);
        assert_eq!(shape(&n), "row(row(4,1),col(2,col(5,3)))");
        assert!(!n.insert(99, Side::Left, 6));
    }

    #[test]
    fn closing_gives_space_to_the_neighbour() {
        assert_eq!(shape(&sample().remove(2).unwrap()), "row(1,3)");
        assert_eq!(shape(&sample().remove(1).unwrap()), "col(2,3)");
        assert!(Node::Leaf(1).remove(1).is_none());
    }

    #[test]
    fn moving_and_swapping() {
        let mut n = sample();
        n.move_to(3, 1, Side::Left);
        assert_eq!(shape(&n), "row(row(3,1),2)");
        n.move_to(3, 2, Side::Middle);
        assert_eq!(shape(&n), "row(row(2,1),3)");
        n.move_to(3, 3, Side::Left);
        n.move_to(3, 42, Side::Left);
        assert_eq!(shape(&n), "row(row(2,1),3)");
    }

    #[test]
    fn rects_fill_the_area_without_overlap() {
        let area = Rect::from_min_size(Pos2::new(10.0, 20.0), vec2(805.0, 605.0));
        let (panes, divs) = sample().arrange(area);
        let total: f32 = panes.iter().map(|p| p.1.area()).chain(divs.iter().map(|d| d.rect.area())).sum();
        assert!((total - area.area()).abs() < 1.0);
        for (i, a) in panes.iter().enumerate() {
            for b in &panes[i + 1..] {
                assert!(!a.1.shrink(0.1).intersects(b.1.shrink(0.1)));
            }
        }
    }

    #[test]
    fn dividers_resize_the_right_split_and_never_hide_a_terminal() {
        let mut n = sample();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 1000.0));
        let inner = n.arrange(area).1.into_iter().find(|d| d.dir == Dir::Col).unwrap();
        n.set_ratio(&inner.path, 0.25);
        let r = n.arrange(area).0;
        assert!((r[1].1.height() - 248.75).abs() < 1.0);
        assert!((r[0].1.height() - 1000.0).abs() < 0.1);
        n.set_ratio(&inner.path, -5.0);
        assert!(n.arrange(area).0[1].1.height() > 50.0);
    }

    #[test]
    fn drop_side_follows_the_pointer() {
        let r = Rect::from_min_size(Pos2::ZERO, vec2(100.0, 100.0));
        assert_eq!(side_at(r, Pos2::new(5.0, 50.0)), Side::Left);
        assert_eq!(side_at(r, Pos2::new(50.0, 95.0)), Side::Bottom);
        assert_eq!(side_at(r, Pos2::new(50.0, 50.0)), Side::Middle);
    }
}
