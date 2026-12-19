// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]

use systemd_sysctl::{parse_conf, render_conf, valid_key};

#[test]
fn sysctl_parse_validate_and_render_roundtrip() {
    // Arrange
    let text = "vm.swappiness = 10\nnet.ipv4.ip_forward = 0\n";

    // Act
    let entries = parse_conf(text).expect("parse sysctl");
    let rendered = render_conf(&entries);

    // Assert
    assert!(valid_key("vm.swappiness"));
    assert!(!valid_key("../etc/passwd"));
    assert_eq!(entries.len(), 2);
    assert!(rendered.contains("vm.swappiness = 10"));
}
