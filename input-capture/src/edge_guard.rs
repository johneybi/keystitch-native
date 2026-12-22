use crate::Position;

// After a return, the pointer must travel a small distance into the local
// screen before the same edge can be crossed again. This is spatial rather
// than a timer, so a deliberate second crossing can still be immediate.
const REARM_DISTANCE: f64 = 8.0;

#[derive(Debug, Default)]
pub(crate) struct EdgeGuard(Option<(Position, f64)>);

impl EdgeGuard {
    pub(crate) fn block(&mut self, edge: Position, x: f64, y: f64) {
        self.0 = Some((edge, Self::coordinate(edge, x, y)));
    }

    pub(crate) fn update(&mut self, x: f64, y: f64) {
        if let Some((edge, boundary)) = self.0 {
            let offset = Self::coordinate(edge, x, y) - boundary;
            let inward = match edge {
                Position::Left | Position::Top => offset,
                Position::Right | Position::Bottom => -offset,
            };
            if inward >= REARM_DISTANCE {
                self.0 = None;
            }
        }
    }

    pub(crate) fn allows(&self, edge: Position) -> bool {
        self.0.is_none_or(|(blocked, _)| blocked != edge)
    }

    fn coordinate(edge: Position, x: f64, y: f64) -> f64 {
        match edge {
            Position::Left | Position::Right => x,
            Position::Top | Position::Bottom => y,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_edge_requires_inward_motion_and_other_edges_still_work() {
        for (edge, inward_x, inward_y) in [
            (Position::Left, 8., 0.),
            (Position::Right, -8., 0.),
            (Position::Top, 0., 8.),
            (Position::Bottom, 0., -8.),
        ] {
            let mut guard = EdgeGuard::default();
            guard.block(edge, 100., 100.);
            guard.update(100. - inward_x, 100. - inward_y);
            assert!(!guard.allows(edge));
            guard.update(100. + inward_x / 2., 100. + inward_y / 2.);
            assert!(!guard.allows(edge));
            assert!(guard.allows(edge.opposite()));
            guard.update(100. + inward_x, 100. + inward_y);
            assert!(guard.allows(edge));
        }
    }
}
