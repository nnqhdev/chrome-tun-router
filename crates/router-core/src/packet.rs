use std::net::{Ipv4Addr, Ipv6Addr};

pub const PROTO_TCP: u8 = 6;
pub const PROTO_UDP: u8 = 17;

#[derive(Debug, Clone, Copy)]
pub struct Ipv4PacketView<'a> {
    pub src_ip: Ipv4Addr,
    pub dst_ip: Ipv4Addr,
    pub protocol: u8,
    pub header_len: usize,
    pub total_len: usize,
    pub payload: &'a [u8],
}

#[derive(Debug, Clone, Copy)]
pub struct TcpHeaderView<'a> {
    pub src_port: u16,
    pub dst_port: u16,
    pub flags: u8,
    pub payload: &'a [u8],
}

impl<'a> TcpHeaderView<'a> {
    pub fn is_syn(&self) -> bool {
        (self.flags & 0x02) != 0
    }

    pub fn is_ack(&self) -> bool {
        (self.flags & 0x10) != 0
    }

    pub fn is_syn_only(&self) -> bool {
        self.is_syn() && !self.is_ack()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct UdpPacketView<'a> {
    pub src_port: u16,
    pub dst_port: u16,
    pub payload: &'a [u8],
}

pub fn parse_ipv4(pkt: &[u8]) -> Option<Ipv4PacketView<'_>> {
    if pkt.len() < 20 {
        return None;
    }
    let version = pkt[0] >> 4;
    if version != 4 {
        return None;
    }
    let ihl = ((pkt[0] & 0x0F) as usize) * 4;
    if ihl < 20 || pkt.len() < ihl {
        return None;
    }
    let total_len = u16::from_be_bytes([pkt[2], pkt[3]]) as usize;
    if total_len < ihl || pkt.len() < total_len {
        return None;
    }
    let protocol = pkt[9];
    let src_ip = Ipv4Addr::new(pkt[12], pkt[13], pkt[14], pkt[15]);
    let dst_ip = Ipv4Addr::new(pkt[16], pkt[17], pkt[18], pkt[19]);
    Some(Ipv4PacketView {
        src_ip,
        dst_ip,
        protocol,
        header_len: ihl,
        total_len,
        payload: &pkt[ihl..total_len],
    })
}

pub fn parse_tcp(payload: &[u8]) -> Option<TcpHeaderView<'_>> {
    if payload.len() < 20 {
        return None;
    }
    let src_port = u16::from_be_bytes([payload[0], payload[1]]);
    let dst_port = u16::from_be_bytes([payload[2], payload[3]]);
    let data_offset = ((payload[12] >> 4) as usize) * 4;
    if data_offset < 20 || payload.len() < data_offset {
        return None;
    }
    let flags = payload[13];
    Some(TcpHeaderView {
        src_port,
        dst_port,
        flags,
        payload: &payload[data_offset..],
    })
}

pub fn parse_udp(payload: &[u8]) -> Option<UdpPacketView<'_>> {
    if payload.len() < 8 {
        return None;
    }
    let src_port = u16::from_be_bytes([payload[0], payload[1]]);
    let dst_port = u16::from_be_bytes([payload[2], payload[3]]);
    let udp_len = u16::from_be_bytes([payload[4], payload[5]]) as usize;
    if udp_len < 8 || payload.len() < udp_len {
        return None;
    }
    Some(UdpPacketView {
        src_port,
        dst_port,
        payload: &payload[8..udp_len],
    })
}

pub fn internet_checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut chunks = data.chunks_exact(2);
    for chunk in &mut chunks {
        sum += u16::from_be_bytes([chunk[0], chunk[1]]) as u32;
    }
    if let Some(&rem) = chunks.remainder().first() {
        sum += (rem as u32) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

pub fn build_ipv4_udp_packet(
    src_ip: Ipv4Addr,
    dst_ip: Ipv4Addr,
    src_port: u16,
    dst_port: u16,
    payload: &[u8],
) -> Vec<u8> {
    let udp_len = (8 + payload.len()) as u16;
    let total_len = 20u16 + udp_len;
    let mut pkt = vec![0u8; total_len as usize];

    // IPv4 header
    pkt[0] = 0x45; // v4, IHL=5
    pkt[1] = 0;
    pkt[2..4].copy_from_slice(&total_len.to_be_bytes());
    pkt[4..6].copy_from_slice(&0x1234u16.to_be_bytes());
    pkt[6..8].copy_from_slice(&0x4000u16.to_be_bytes()); // DF
    pkt[8] = 64; // TTL
    pkt[9] = PROTO_UDP;
    pkt[12..16].copy_from_slice(&src_ip.octets());
    pkt[16..20].copy_from_slice(&dst_ip.octets());
    let ip_csum = internet_checksum(&pkt[..20]);
    pkt[10..12].copy_from_slice(&ip_csum.to_be_bytes());

    // UDP header
    pkt[20..22].copy_from_slice(&src_port.to_be_bytes());
    pkt[22..24].copy_from_slice(&dst_port.to_be_bytes());
    pkt[24..26].copy_from_slice(&udp_len.to_be_bytes());
    pkt[28..].copy_from_slice(payload);

    // UDP pseudo-header + UDP segment checksum
    let mut pseudo = Vec::with_capacity(12 + udp_len as usize);
    pseudo.extend_from_slice(&src_ip.octets());
    pseudo.extend_from_slice(&dst_ip.octets());
    pseudo.push(0);
    pseudo.push(PROTO_UDP);
    pseudo.extend_from_slice(&udp_len.to_be_bytes());
    pseudo.extend_from_slice(&pkt[20..]);
    let mut udp_csum = internet_checksum(&pseudo);
    if udp_csum == 0 {
        udp_csum = 0xFFFF;
    }
    pkt[26..28].copy_from_slice(&udp_csum.to_be_bytes());

    pkt
}

pub const PROTO_ICMPV6: u8 = 58;

#[derive(Debug, Clone, Copy)]
pub struct Ipv6PacketView<'a> {
    pub src_ip: Ipv6Addr,
    pub dst_ip: Ipv6Addr,
    pub next_header: u8,
    pub payload: &'a [u8],
}

pub fn parse_ipv6(pkt: &[u8]) -> Option<Ipv6PacketView<'_>> {
    if pkt.len() < 40 || (pkt[0] >> 4) != 6 {
        return None;
    }
    let payload_len = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
    let total_len = 40 + payload_len;
    if pkt.len() < total_len {
        return None;
    }
    let next_header = pkt[6];
    let src_bytes: [u8; 16] = pkt[8..24].try_into().ok()?;
    let dst_bytes: [u8; 16] = pkt[24..40].try_into().ok()?;
    Some(Ipv6PacketView {
        src_ip: Ipv6Addr::from(src_bytes),
        dst_ip: Ipv6Addr::from(dst_bytes),
        next_header,
        payload: &pkt[40..total_len],
    })
}

pub fn build_ipv6_udp_packet(
    src_ip: Ipv6Addr,
    dst_ip: Ipv6Addr,
    src_port: u16,
    dst_port: u16,
    payload: &[u8],
) -> Vec<u8> {
    let udp_len = (8 + payload.len()) as u16;
    let total_len = 40 + udp_len as usize;
    let mut pkt = vec![0u8; total_len];

    pkt[0] = 0x60;
    pkt[4..6].copy_from_slice(&udp_len.to_be_bytes());
    pkt[6] = PROTO_UDP;
    pkt[7] = 64;
    pkt[8..24].copy_from_slice(&src_ip.octets());
    pkt[24..40].copy_from_slice(&dst_ip.octets());

    pkt[40..42].copy_from_slice(&src_port.to_be_bytes());
    pkt[42..44].copy_from_slice(&dst_port.to_be_bytes());
    pkt[44..46].copy_from_slice(&udp_len.to_be_bytes());
    pkt[48..].copy_from_slice(payload);

    let mut pseudo = Vec::with_capacity(40 + udp_len as usize);
    pseudo.extend_from_slice(&src_ip.octets());
    pseudo.extend_from_slice(&dst_ip.octets());
    pseudo.extend_from_slice(&(udp_len as u32).to_be_bytes());
    pseudo.extend_from_slice(&[0, 0, 0, PROTO_UDP]);
    pseudo.extend_from_slice(&pkt[40..]);
    let mut udp_csum = internet_checksum(&pseudo);
    if udp_csum == 0 {
        udp_csum = 0xFFFF;
    }
    pkt[46..48].copy_from_slice(&udp_csum.to_be_bytes());
    pkt
}

/// Builds an ICMPv6 Type 1 (Destination Unreachable), Code 1 (Administratively Prohibited)
/// response for an IPv6 packet so dual-stack browsers immediately fall back to IPv4 over TUN.
pub fn build_icmpv6_prohibited(ipv6_pkt: &[u8]) -> Option<Vec<u8>> {
    if ipv6_pkt.len() < 40 || (ipv6_pkt[0] >> 4) != 6 {
        return None;
    }
    let next_hdr = ipv6_pkt[6];
    let src = &ipv6_pkt[8..24];
    let dst = &ipv6_pkt[24..40];

    // Never reply to ICMPv6 (avoids error loops) or multicast/unspecified addresses.
    if next_hdr == PROTO_ICMPV6 || dst[0] == 0xFF || dst == [0u8; 16] || src == [0u8; 16] {
        return None;
    }

    let quoted_len = ipv6_pkt.len().min(1232); // Keep total <= 1280 IPv6 minimum MTU
    let icmp_len = (8 + quoted_len) as u16;
    let total_len = 40 + icmp_len as usize;
    let mut out = vec![0u8; total_len];

    // IPv6 header (swap src/dst)
    out[0] = 0x60;
    out[4..6].copy_from_slice(&icmp_len.to_be_bytes());
    out[6] = PROTO_ICMPV6;
    out[7] = 64; // Hop Limit
    out[8..24].copy_from_slice(dst);
    out[24..40].copy_from_slice(src);

    // ICMPv6 header: Type=1 (Dest Unreachable), Code=1 (Administratively Prohibited)
    out[40] = 1;
    out[41] = 1;
    // bytes 42..44 checksum, 44..48 unused (zeros)
    out[48..].copy_from_slice(&ipv6_pkt[..quoted_len]);

    // IPv6 pseudo-header + ICMPv6 checksum
    let mut pseudo = Vec::with_capacity(40 + icmp_len as usize);
    pseudo.extend_from_slice(&out[8..24]); // src
    pseudo.extend_from_slice(&out[24..40]); // dst
    pseudo.extend_from_slice(&(icmp_len as u32).to_be_bytes());
    pseudo.extend_from_slice(&[0, 0, 0, PROTO_ICMPV6]);
    pseudo.extend_from_slice(&out[40..]);
    let csum = internet_checksum(&pseudo);
    out[42..44].copy_from_slice(&csum.to_be_bytes());

    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_icmpv6_prohibited_response() {
        let mut req = vec![0u8; 60];
        req[0] = 0x60;
        req[4..6].copy_from_slice(&20u16.to_be_bytes());
        req[6] = PROTO_TCP;
        req[7] = 64;
        req[8..24].copy_from_slice(&[0xfd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2]);
        req[24..40].copy_from_slice(&[0x26, 0x06, 0x47, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x11, 0x11]);

        let resp = build_icmpv6_prohibited(&req).unwrap();
        assert_eq!(resp[0] >> 4, 6);
        assert_eq!(resp[6], PROTO_ICMPV6);
        assert_eq!(resp[40], 1);
        assert_eq!(resp[41], 1);
        assert_eq!(&resp[8..24], &req[24..40]);
        assert_eq!(&resp[24..40], &req[8..24]);

        let icmp_len = u16::from_be_bytes([resp[4], resp[5]]) as u32;
        let mut pseudo = Vec::new();
        pseudo.extend_from_slice(&resp[8..24]);
        pseudo.extend_from_slice(&resp[24..40]);
        pseudo.extend_from_slice(&icmp_len.to_be_bytes());
        pseudo.extend_from_slice(&[0, 0, 0, PROTO_ICMPV6]);
        pseudo.extend_from_slice(&resp[40..]);
        assert_eq!(internet_checksum(&pseudo), 0);
    }

    #[test]
    fn roundtrips_ipv6_udp_and_validates_checksum() {
        let src = Ipv6Addr::new(0xfd00, 0x88, 0, 0, 0, 0, 0, 2);
        let dst = Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111);
        let pkt = build_ipv6_udp_packet(src, dst, 51234, 443, b"quic-v6");
        let view = parse_ipv6(&pkt).unwrap();
        assert_eq!(view.src_ip, src);
        assert_eq!(view.dst_ip, dst);
        assert_eq!(view.next_header, PROTO_UDP);
        let udp = parse_udp(view.payload).unwrap();
        assert_eq!(udp.src_port, 51234);
        assert_eq!(udp.dst_port, 443);
        assert_eq!(udp.payload, b"quic-v6");

        let udp_len = (8 + udp.payload.len()) as u32;
        let mut pseudo = Vec::new();
        pseudo.extend_from_slice(&src.octets());
        pseudo.extend_from_slice(&dst.octets());
        pseudo.extend_from_slice(&udp_len.to_be_bytes());
        pseudo.extend_from_slice(&[0, 0, 0, PROTO_UDP]);
        pseudo.extend_from_slice(&pkt[40..]);
        assert_eq!(internet_checksum(&pseudo), 0);
    }

    #[test]
    fn roundtrips_ipv4_udp_and_validates_checksums() {
        let src = Ipv4Addr::new(10, 88, 0, 2);
        let dst = Ipv4Addr::new(1, 1, 1, 1);
        let pkt = build_ipv4_udp_packet(src, dst, 54321, 53, b"hello-dns");
        let ip = parse_ipv4(&pkt).unwrap();
        assert_eq!(ip.src_ip, src);
        assert_eq!(ip.dst_ip, dst);
        assert_eq!(ip.protocol, PROTO_UDP);
        assert_eq!(internet_checksum(&pkt[..20]), 0);

        let udp = parse_udp(ip.payload).unwrap();
        assert_eq!(udp.src_port, 54321);
        assert_eq!(udp.dst_port, 53);
        assert_eq!(udp.payload, b"hello-dns");
    }
}
