use super::t::T;
use super::x::X;

impl X {
    /// Calls the inherited provided method, and a free function.
    pub fn run(&self) -> u64 {
        self.d() + super::f::free()
    }
}
