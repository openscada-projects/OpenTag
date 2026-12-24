//! The codec of the driver against the simulator that answers List Identity over UDP, as a device answers whoever has no session with
//! it. The simulator has a codec of its own.

use std::time::Duration;

use opentag_driver_ab_logix::cip::{self, Identity};
use opentag_testkit::{EnipOptions, EnipSim};
use tokio::net::UdpSocket;

#[tokio::test]
async fn the_codec_asks_and_reads_who_each_device_is() {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    for who in [EnipOptions::compact_logix(), EnipOptions::control_logix_module(), EnipOptions::default()] {
        let sim = EnipSim::start(who.clone()).await.unwrap();
        let context = *b"question";
        socket.send_to(&cip::encap(cip::CMD_LIST_IDENTITY, 0, context, &[]), sim.addr()).await.unwrap();
        let mut answer = [0u8; 512];
        let came = tokio::time::timeout(Duration::from_secs(30), socket.recv_from(&mut answer)).await;
        let (n, from) = came.expect("an answer within 30 s").unwrap();
        assert_eq!(from, sim.addr());

        let (header, body) = answer[..n].split_at(cip::ENCAP_HEADER_LEN);
        let header = cip::parse_encap_header(header).unwrap();
        assert_eq!((header.command, header.status, header.context), (cip::CMD_LIST_IDENTITY, 0, context));
        assert_eq!(usize::from(header.length), body.len());
        let want = Identity {
            vendor: who.vendor_id,
            device_type: who.device_type,
            product_code: who.product_code,
            major: who.revision.0,
            minor: who.revision.1,
            status: who.status,
            serial: who.serial,
            product_name: who.product_name,
        };
        assert_eq!(cip::parse_list_identity(body).unwrap(), want);
    }
}
