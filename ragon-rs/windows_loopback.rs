//! The Windows sandbox account's loopback (tracker #2789). Codex closes it with Windows Firewall
//! rules, which do not stop loopback connections; these filters of the platform below them do.
//! Compiled into Codex's `windows-sandbox-rs` as `wfp::loopback` by patch 0071.

use super::filter_specs::ConditionSpec;
use super::filter_specs::FilterSpec;
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_LAYER_ALE_AUTH_CONNECT_V4;
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_LAYER_ALE_AUTH_CONNECT_V6;
use windows_sys::Win32::Networking::WinSock::IPPROTO_TCP;
use windows_sys::core::GUID;

/// Every protocol and port, on any address of this machine that Windows treats as loopback.
const BLOCK: &[ConditionSpec] = &[ConditionSpec::User, ConditionSpec::Loopback];
/// The managed proxy's ports are added when the filter is made; without one it is not made.
const PROXY: &[ConditionSpec] = &[
    ConditionSpec::User,
    ConditionSpec::Loopback,
    ConditionSpec::Protocol(IPPROTO_TCP as u8),
];

pub(super) const BLOCKS: &[FilterSpec] = &[
    FilterSpec {
        key: GUID::from_u128(0x6d0b9c1e_52a7_4f38_9e64_1c7f0a2b8d41),
        name: "ragon_wfp_loopback_v4",
        description: "Block sandbox-account loopback v4",
        layer_key: FWPM_LAYER_ALE_AUTH_CONNECT_V4,
        conditions: BLOCK,
    },
    FilterSpec {
        key: GUID::from_u128(0x0e8f4a73_c5d2_4b16_a9f7_63d18e5c2b90),
        name: "ragon_wfp_loopback_v6",
        description: "Block sandbox-account loopback v6",
        layer_key: FWPM_LAYER_ALE_AUTH_CONNECT_V6,
        conditions: BLOCK,
    },
];

pub(super) const PROXY_PERMITS: &[FilterSpec] = &[
    FilterSpec {
        key: GUID::from_u128(0xb3527d08_1f9e_4c6a_8d35_e70a94c61f2b),
        name: "ragon_wfp_loopback_proxy_v4",
        description: "Leave the managed proxy open to the sandbox account v4",
        layer_key: FWPM_LAYER_ALE_AUTH_CONNECT_V4,
        conditions: PROXY,
    },
    FilterSpec {
        key: GUID::from_u128(0x47c6e1fa_8b03_4d59_b2e8_95f13a7d064c),
        name: "ragon_wfp_loopback_proxy_v6",
        description: "Leave the managed proxy open to the sandbox account v6",
        layer_key: FWPM_LAYER_ALE_AUTH_CONNECT_V6,
        conditions: PROXY,
    },
];

/// The filters to block with and the ones to permit with, as the firewall rules have it: nothing
/// is closed while local binding is allowed, and only a named proxy port stays open otherwise.
pub(super) fn wanted(
    proxy_ports: &[u16],
    allow_local_binding: bool,
) -> (&'static [FilterSpec], &'static [FilterSpec]) {
    match (allow_local_binding, proxy_ports.is_empty()) {
        (true, _) => (&[], &[]),
        (false, true) => (BLOCKS, &[]),
        (false, false) => (BLOCKS, PROXY_PERMITS),
    }
}

#[cfg(test)]
mod tests {
    use super::super::filter_specs::ConditionSpec;
    use super::super::filter_specs::FILTER_SPECS;
    use super::super::filter_specs::FilterSpec;
    use super::BLOCKS;
    use super::PROXY_PERMITS;
    use super::wanted;
    use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_LAYER_ALE_AUTH_CONNECT_V4;
    use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_LAYER_ALE_AUTH_CONNECT_V6;
    use windows_sys::Win32::Networking::WinSock::IPPROTO_TCP;
    use windows_sys::Win32::Networking::WinSock::IPPROTO_UDP;

    /// Whether the filters stop the sandbox account's connection, decided as Windows does: a permit
    /// outweighs the blocks beside it, and any matching block counts otherwise.
    fn blocked(
        v6: bool,
        protocol: i32,
        port: u16,
        loopback: bool,
        ports: &[u16],
        local: bool,
    ) -> bool {
        let layer = if v6 {
            FWPM_LAYER_ALE_AUTH_CONNECT_V6
        } else {
            FWPM_LAYER_ALE_AUTH_CONNECT_V4
        };
        let hits = |spec: &FilterSpec| {
            spec.layer_key.data1 == layer.data1
                && spec.conditions.iter().all(|condition| match condition {
                    ConditionSpec::User => true,
                    ConditionSpec::Loopback => loopback,
                    ConditionSpec::Protocol(wanted) => i32::from(*wanted) == protocol,
                    ConditionSpec::RemotePort(wanted) => *wanted == port,
                })
        };
        let (blocks, permits) = wanted(ports, local);
        let permitted = ports.contains(&port) && permits.iter().any(hits);
        !permitted && FILTER_SPECS.iter().chain(blocks).any(hits)
    }

    #[test]
    fn an_airgapped_command_reaches_no_service_on_this_machine() {
        for v6 in [false, true] {
            for protocol in [IPPROTO_TCP, IPPROTO_UDP] {
                for port in [1, 80, 3128, 8000, 8790, 65535] {
                    assert!(
                        blocked(v6, protocol, port, true, &[], false),
                        "v6={v6} protocol={protocol} port={port}"
                    );
                }
            }
        }
    }

    #[test]
    fn only_the_managed_proxys_tcp_ports_stay_open() {
        let ports = [3128, 8081];
        for v6 in [false, true] {
            for port in ports {
                assert!(!blocked(v6, IPPROTO_TCP, port, true, &ports, false));
                assert!(blocked(v6, IPPROTO_UDP, port, true, &ports, false));
            }
            assert!(blocked(v6, IPPROTO_TCP, 8000, true, &ports, false));
        }
    }

    #[test]
    fn local_binding_leaves_loopback_open() {
        assert!(!blocked(false, IPPROTO_TCP, 8000, true, &[], true));
        assert!(!blocked(true, IPPROTO_UDP, 8000, true, &[3128], true));
    }

    #[test]
    fn the_loopback_filters_match_loopback_only_and_have_their_own_keys() {
        assert!(!blocked(false, IPPROTO_TCP, 8000, false, &[], false));
        let mut keys = FILTER_SPECS
            .iter()
            .chain(BLOCKS)
            .chain(PROXY_PERMITS)
            .map(|spec| {
                (
                    spec.key.data1,
                    spec.key.data2,
                    spec.key.data3,
                    spec.key.data4,
                )
            })
            .collect::<Vec<_>>();
        let all = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), all);
    }
}
