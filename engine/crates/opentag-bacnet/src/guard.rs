//! The last check before a datagram leaves (ADR-0008): only what a read-only client sends passes. The framing
//! API cannot build anything else; this refuses it anyway, so a new code path cannot slip a write through.

use crate::apdu::{self, Apdu};
use crate::bvlc::{self, Bvlc};
use crate::npdu;
use crate::service::{confirmed, unconfirmed};

/// `Ok` for Register-Foreign-Device, and for a unicast, broadcast or distributed datagram holding a Who-Is, a
/// ReadProperty, ReadPropertyMultiple or SubscribeCOV request, a client's SegmentACK, or the SimpleACK of a
/// ConfirmedCOVNotification (D-494): the reply a device waits for after it reports a change. That ACK answers a
/// report; it names no object and carries no value, so it cannot change anything in a device.
pub fn check_read_only(datagram: &[u8]) -> Result<(), String> {
    let refuse = |why: String| Err(format!("refused to send: {why} (read-only, ADR-0008)"));
    let link = match bvlc::parse(datagram) {
        Ok(l) => l,
        Err(e) => return refuse(e.0),
    };
    let body = match link {
        Bvlc::RegisterForeignDevice { .. } => return Ok(()),
        Bvlc::OriginalUnicast(n) | Bvlc::OriginalBroadcast(n) | Bvlc::DistributeBroadcast(n) => n,
        other => return refuse(format!("BVLC {other:?}")),
    };
    let network = match npdu::parse(body) {
        Ok(n) => n,
        Err(e) => return refuse(e.0),
    };
    if network.network_message.is_some() {
        return refuse("a network layer message".into());
    }
    match apdu::parse(network.apdu) {
        Ok(Apdu::ConfirmedRequest {
            segment: None,
            service: confirmed::SUBSCRIBE_COV | confirmed::READ_PROPERTY | confirmed::READ_PROPERTY_MULTIPLE,
            ..
        }) => Ok(()),
        Ok(Apdu::ConfirmedRequest { service, .. }) => refuse(format!("confirmed service {service}")),
        Ok(Apdu::Unconfirmed { service: unconfirmed::WHO_IS, .. }) => Ok(()),
        Ok(Apdu::Unconfirmed { service, .. }) => refuse(format!("unconfirmed service {service}")),
        Ok(Apdu::SegmentAck { server: false, .. }) => Ok(()),
        Ok(Apdu::SimpleAck { service: confirmed::CONFIRMED_COV_NOTIFICATION, .. }) => Ok(()),
        Ok(other) => refuse(format!("{other:?}")),
        Err(e) => refuse(e.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{PropertyRef, Request};
    use crate::value::ObjectId;

    fn unicast(apdu: &[u8]) -> Vec<u8> {
        bvlc::frame(bvlc::function::ORIGINAL_UNICAST, &npdu::encode(None, None, true, apdu))
    }

    #[test]
    fn what_a_read_only_client_sends_passes() {
        let object = ObjectId::new(0, 1);
        for request in [
            Request::ReadProperty { object, property: PropertyRef::new(85) },
            Request::ReadPropertyMultiple(vec![]),
            Request::SubscribeCov { process: 1, object, lifetime: Some(60) },
        ] {
            check_read_only(&unicast(&request.apdu(1, 1476, true))).unwrap();
        }
        check_read_only(&unicast(&apdu::unconfirmed(unconfirmed::WHO_IS, &[]))).unwrap();
        check_read_only(&unicast(&apdu::segment_ack(false, 1, 0, 1))).unwrap();
        // the acknowledgement of a ConfirmedCOVNotification: a SimpleACK of service 1, and no other
        check_read_only(&unicast(&[0x20, 7, confirmed::CONFIRMED_COV_NOTIFICATION])).unwrap();
        check_read_only(&bvlc::register_foreign_device(600)).unwrap();
    }

    #[test]
    fn every_other_service_is_refused() {
        // every confirmed service that is not one of the three: WriteProperty 15, WritePropertyMultiple 16,
        // DeviceCommunicationControl 17, ReinitializeDevice 20, CreateObject 10, ...
        for service in (0..=255u8).filter(|s| ![5, 12, 14].contains(s)) {
            assert!(check_read_only(&unicast(&[0x02, 0x05, 1, service])).is_err(), "confirmed {service}");
        }
        // every unconfirmed service but Who-Is: TimeSynchronization 6, WriteGroup 10, I-Am 0, ...
        for service in (0..=255u8).filter(|s| *s != unconfirmed::WHO_IS) {
            assert!(check_read_only(&unicast(&[0x10, service])).is_err(), "unconfirmed {service}");
        }
        // a segmented request, a SimpleACK of any other service (the ack of a write is service 15), a server's
        // SegmentACK, a network message
        assert!(check_read_only(&unicast(&[0x08, 0x05, 1, 0, 1, 12])).is_err());
        for service in (0..=255u8).filter(|s| *s != confirmed::CONFIRMED_COV_NOTIFICATION) {
            assert!(check_read_only(&unicast(&[0x20, 1, service])).is_err(), "SimpleACK of service {service}");
        }
        // other replies: a ComplexACK, an Error, a Reject, an Abort
        for pdu in [[0x30u8, 1, 1], [0x50, 1, 1], [0x60, 1, 1], [0x70, 1, 1]] {
            assert!(check_read_only(&unicast(&pdu)).is_err(), "{pdu:?}");
        }
        assert!(check_read_only(&unicast(&[0x41, 1, 0, 1])).is_err());
        assert!(check_read_only(&bvlc::frame(0x0A, &[1, 0x80, 0x01])).is_err());
        // Write-Broadcast-Distribution-Table and Delete-Foreign-Device-Table-Entry
        assert!(check_read_only(&bvlc::frame(0x01, &[0; 10])).is_err());
        assert!(check_read_only(&bvlc::frame(0x08, &[0; 6])).is_err());
    }
}
