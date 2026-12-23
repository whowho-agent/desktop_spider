//! Симуляция существа. Координаты в логических точках, Y вниз.
//! Перед шагом физики сохраняем позу в `snapshot`, для отрисовки передаём долю шага `alpha`.
mod body;
mod creature;
mod draw;
mod gait;
mod ik;
mod leg;
mod pose;
mod silk;

pub use creature::Creature;
pub use pose::Pose;
pub use silk::Silk;
