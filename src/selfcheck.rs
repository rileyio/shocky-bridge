//! A real, in-process check of the pieces that need no network.
//!
//! This is not a placeholder: it encodes and decodes a message for every
//! parameter the collar exposes, verifies the address helpers agree, exercises
//! argument coercion, and pushes a bundle through the same path. If any of that
//! breaks, the wire format is broken.
//!
//! It checks our codec only. It does not talk to VRChat or PiShock, which is
//! why the Tests page no longer runs it: `--check-codec` reports each group on
//! the command line, and `cargo test` keeps the same coverage.

use crate::osc::{Arg, Bundle, Packet, decode, encode};
use crate::params::{self, Kind, PARAMS};

pub struct Report {
    /// Parameter packets that encoded and decoded back to themselves.
    pub parameters: usize,
    /// Addresses that mapped back to their contract name.
    pub addresses: usize,
    /// Names found in the shipped parameter table.
    pub table: usize,
    /// The timetag-plus-nested-packet bundle round-tripped.
    pub bundle: bool,
    /// The argument coercions agree with each other.
    pub coercion: bool,
    pub failures: Vec<String>,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.failures.is_empty()
    }

    pub fn total(&self) -> usize {
        PARAMS.len()
    }
}

pub fn codec_round_trip(prefix: &str) -> Report {
    let mut failures = Vec::new();
    let mut parameters = 0;
    let mut addresses = 0;
    let mut table = 0;

    for spec in PARAMS {
        let address = params::address(prefix, spec.name);
        let arg = match spec.kind {
            Kind::Bool => Arg::Bool(true),
            Kind::Int => Arg::Int(1),
            Kind::Float => Arg::Float(0.25),
        };
        let packet = Packet::message(address.clone(), vec![arg]);

        match decode(&encode(&packet)) {
            Ok(decoded) if decoded == packet => parameters += 1,
            Ok(_) => failures.push(format!("{}: decoded to a different packet", spec.name)),
            Err(err) => failures.push(format!("{}: {err}", spec.name)),
        }

        if params::name_from_address(prefix, &address) == Some(spec.name) {
            addresses += 1;
        } else {
            failures.push(format!("{}: address does not round-trip", spec.name));
        }
        if params::find(spec.name).is_some() {
            table += 1;
        } else {
            failures.push(format!("{}: missing from the table", spec.name));
        }
    }

    let inner = Packet::message(params::address(prefix, "codeon"), vec![Arg::Bool(true)]);
    let bundle = Packet::Bundle(Bundle {
        timetag: 1,
        packets: vec![inner],
    });
    let bundle_ok = match decode(&encode(&bundle)) {
        Ok(decoded) if decoded == bundle => true,
        Ok(_) => {
            failures.push("bundle: decoded to a different packet".into());
            false
        }
        Err(err) => {
            failures.push(format!("bundle: {err}"));
            false
        }
    };

    let coercion = Arg::Int(1).as_bool() == Some(true)
        && Arg::Float(0.5).as_f32() == Some(0.5)
        && Arg::Bool(true).as_i32() == Some(1);
    if !coercion {
        failures.push("argument coercion is inconsistent".into());
    }

    Report {
        parameters,
        addresses,
        table,
        bundle: bundle_ok,
        coercion,
        failures,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_contract_round_trips() {
        let report = codec_round_trip("pishock/");
        assert!(report.passed(), "{:?}", report.failures);
        assert_eq!(report.parameters, 11);
        assert_eq!(report.addresses, 11);
        assert_eq!(report.table, 11);
        assert!(report.bundle);
        assert!(report.coercion);
    }

    #[test]
    fn a_different_prefix_also_works() {
        let report = codec_round_trip("shocky/");
        assert!(report.passed(), "{:?}", report.failures);
    }
}
