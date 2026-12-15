use super::Arity;

#[test]
fn argument_count_bounds() {
    assert!(matches!(Arity::check(1, 0), Err(Arity::Exactly(1))));
    assert!(Arity::check(1, 1).is_ok());
    assert!(matches!(Arity::check(1..=1, 2), Err(Arity::Exactly(1))));

    assert!(Arity::check(0..=1, 0).is_ok());
    assert!(Arity::check(0..=1, 1).is_ok());
    assert!(matches!(Arity::check(0..=1, 2), Err(Arity::AtMost(1))));

    assert!(Arity::check(..=2, 0).is_ok());
    assert!(Arity::check(..=2, 2).is_ok());
    assert!(matches!(Arity::check(..=2, 3), Err(Arity::AtMost(2))));

    assert!(matches!(Arity::check(2.., 1), Err(Arity::AtLeast(2))));
    assert!(Arity::check(2.., 2).is_ok());
    assert!(Arity::check(2.., usize::MAX).is_ok());
}
