//! Circuitry's reflector prime (`core/primes.py::REFLECTOR_PRIME_V1`),
//! copied byte for byte by
//! `electricity/scripts/generate_reflector_prime.py --check` into
//! `reflector_prime.txt`. `ReflectorDefinition.prime_template`'s
//! default is this file read as a raw string, no normalization: the
//! compiler uses this constant for a `reflector` effect that omits
//! `prime_template:`.
//!
//! `reflector_repair.txt` is `REFLECTOR_REPAIR_V1`, copied the same way.

/// Circuitry's default reflector prime, byte for byte.
pub const REFLECTOR_PRIME: &str = include_str!("reflector_prime.txt");

/// What a planner is asked, after its first question, when its plan was refused.
pub const REFLECTOR_REPAIR: &str = include_str!("reflector_repair.txt");
