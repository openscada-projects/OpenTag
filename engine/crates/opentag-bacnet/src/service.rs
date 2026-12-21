//! The services of the read subset (spike §3): Who-Is/I-Am, ReadProperty, ReadPropertyMultiple, SubscribeCOV
//! and the COV notification.
//!
//! [`Request`] is the whole list of confirmed services opentag can send (ADR-0008): there is no variant for
//! WriteProperty or any other service that changes a device.

use crate::apdu::{pdu, Apdu};
use crate::tag::{Reader, Writer, MAX_ELEMENTS};
use crate::value::{BacValue, ObjectId};
use crate::{DecodeError, Result};

pub mod confirmed {
    pub const CONFIRMED_COV_NOTIFICATION: u8 = 1;
    pub const SUBSCRIBE_COV: u8 = 5;
    pub const READ_PROPERTY: u8 = 12;
    pub const READ_PROPERTY_MULTIPLE: u8 = 14;
}

pub mod unconfirmed {
    pub const I_AM: u8 = 0;
    pub const COV_NOTIFICATION: u8 = 2;
    pub const WHO_IS: u8 = 8;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PropertyRef {
    pub property: u32,
    /// Array element: 0 is the length, 1.. the elements.
    pub index: Option<u32>,
}

impl PropertyRef {
    pub fn new(property: u32) -> Self {
        Self { property, index: None }
    }

    pub fn at(property: u32, index: u32) -> Self {
        Self { property, index: Some(index) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadSpec {
    pub object: ObjectId,
    pub properties: Vec<PropertyRef>,
}

/// A confirmed request. These three are all there is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    ReadProperty {
        object: ObjectId,
        property: PropertyRef,
    },
    ReadPropertyMultiple(Vec<ReadSpec>),
    /// Unconfirmed notifications for `lifetime` seconds; `None` cancels the subscription.
    SubscribeCov {
        process: u32,
        object: ObjectId,
        lifetime: Option<u32>,
    },
}

impl Request {
    pub fn service(&self) -> u8 {
        match self {
            Request::ReadProperty { .. } => confirmed::READ_PROPERTY,
            Request::ReadPropertyMultiple(_) => confirmed::READ_PROPERTY_MULTIPLE,
            Request::SubscribeCov { .. } => confirmed::SUBSCRIBE_COV,
        }
    }

    /// The service data.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        match self {
            Request::ReadProperty { object, property } => {
                w.context_object(0, *object);
                w.context_unsigned(1, u64::from(property.property));
                if let Some(i) = property.index {
                    w.context_unsigned(2, u64::from(i));
                }
            }
            Request::ReadPropertyMultiple(specs) => {
                for spec in specs {
                    w.context_object(0, spec.object);
                    w.opening(1);
                    for p in &spec.properties {
                        w.context_unsigned(0, u64::from(p.property));
                        if let Some(i) = p.index {
                            w.context_unsigned(1, u64::from(i));
                        }
                    }
                    w.closing(1);
                }
            }
            Request::SubscribeCov { process, object, lifetime } => {
                w.context_unsigned(0, u64::from(*process));
                w.context_object(1, *object);
                if let Some(seconds) = lifetime {
                    w.context_bool(2, false);
                    w.context_unsigned(3, u64::from(*seconds));
                }
            }
        }
        w.0
    }

    /// The whole unsegmented confirmed-request APDU. `max_apdu` is the size of reply accepted, `segments` says
    /// whether the reply may come in segments (any number of them).
    pub fn apdu(&self, invoke: u8, max_apdu: u16, segments: bool) -> Vec<u8> {
        let flags = if segments { 0x02 } else { 0 };
        let max_segments: u8 = if segments { 7 } else { 0 };
        let mut out = vec![
            (pdu::CONFIRMED_REQUEST << 4) | flags,
            (max_segments << 4) | crate::apdu::apdu_size_code(max_apdu),
            invoke,
            self.service(),
        ];
        out.extend_from_slice(&self.encode());
        out
    }

    /// The request in a parsed confirmed-request APDU (what a device simulator receives). Any other service is
    /// an error.
    pub fn decode(apdu: &Apdu<'_>) -> Result<Request> {
        let Apdu::ConfirmedRequest { service, data, .. } = apdu else {
            return Err(DecodeError::new("not a confirmed request"));
        };
        let mut r = Reader::new(data);
        Ok(match *service {
            confirmed::READ_PROPERTY => {
                let object = r.context_object(0)?;
                let property = r.context_u32(1)?;
                let index = r.at_context(2).then(|| r.context_u32(2)).transpose()?;
                Request::ReadProperty { object, property: PropertyRef { property, index } }
            }
            confirmed::READ_PROPERTY_MULTIPLE => {
                let mut specs = Vec::new();
                while !r.is_empty() {
                    let object = r.context_object(0)?;
                    r.opening(1)?;
                    let mut properties = Vec::new();
                    while !r.at_closing(1) {
                        let property = r.context_u32(0)?;
                        let index = r.at_context(1).then(|| r.context_u32(1)).transpose()?;
                        properties.push(PropertyRef { property, index });
                    }
                    r.closing(1)?;
                    specs.push(ReadSpec { object, properties });
                }
                Request::ReadPropertyMultiple(specs)
            }
            confirmed::SUBSCRIBE_COV => {
                let process = r.context_u32(0)?;
                let object = r.context_object(1)?;
                if r.at_context(2) {
                    r.context(2)?;
                }
                let lifetime = r.at_context(3).then(|| r.context_u32(3)).transpose()?;
                Request::SubscribeCov { process, object, lifetime }
            }
            other => return Err(DecodeError::new(format!("confirmed service {other} is not in the read subset"))),
        })
    }
}

/// The Who-Is service data: every device, or the instances `low..=high`.
pub fn who_is(range: Option<(u32, u32)>) -> Vec<u8> {
    let mut w = Writer::new();
    if let Some((low, high)) = range {
        w.context_unsigned(0, u64::from(low));
        w.context_unsigned(1, u64::from(high));
    }
    w.0
}

pub fn parse_who_is(data: &[u8]) -> Result<Option<(u32, u32)>> {
    if data.is_empty() {
        return Ok(None);
    }
    let mut r = Reader::new(data);
    Ok(Some((r.context_u32(0)?, r.context_u32(1)?)))
}

/// Segmentation-Supported of a device.
pub mod segmentation {
    pub const BOTH: u32 = 0;
    pub const TRANSMIT: u32 = 1;
    pub const RECEIVE: u32 = 2;
    pub const NONE: u32 = 3;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IAm {
    pub device: ObjectId,
    pub max_apdu: u32,
    pub segmentation: u32,
    pub vendor: u32,
}

impl IAm {
    pub fn parse(data: &[u8]) -> Result<IAm> {
        let mut r = Reader::new(data);
        let device = r.app_object()?;
        if device.object_type != crate::names::DEVICE {
            return Err(DecodeError::new("an I-Am without a Device object identifier"));
        }
        let narrow = |v: u64| u32::try_from(v).map_err(|_| DecodeError::new("I-Am number above 32 bits"));
        let max_apdu = narrow(r.app_unsigned()?)?;
        let segmentation = r.app_enumerated()?;
        let vendor = narrow(r.app_unsigned()?)?;
        Ok(IAm { device, max_apdu, segmentation, vendor })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.value(&BacValue::ObjectId(self.device));
        w.value(&BacValue::Unsigned(u64::from(self.max_apdu)));
        w.value(&BacValue::Enumerated(self.segmentation));
        w.value(&BacValue::Unsigned(u64::from(self.vendor)));
        w.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PropertyValue {
    /// The application values of the property (one, or the elements of an array or list).
    Values(Vec<BacValue>),
    Error {
        class: u32,
        code: u32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReadResult {
    pub object: ObjectId,
    pub property: PropertyRef,
    pub value: PropertyValue,
}

/// The service data of a ReadProperty-ACK.
pub fn parse_read_property_ack(data: &[u8]) -> Result<ReadResult> {
    let mut r = Reader::new(data);
    let object = r.context_object(0)?;
    let property = r.context_u32(1)?;
    let index = r.at_context(2).then(|| r.context_u32(2)).transpose()?;
    let values = r.values(3)?;
    Ok(ReadResult { object, property: PropertyRef { property, index }, value: PropertyValue::Values(values) })
}

/// The service data of a ReadPropertyMultiple-ACK: every property of every object, in order.
pub fn parse_read_property_multiple_ack(data: &[u8]) -> Result<Vec<ReadResult>> {
    let mut r = Reader::new(data);
    let mut out = Vec::new();
    while !r.is_empty() {
        let object = r.context_object(0)?;
        r.opening(1)?;
        while !r.at_closing(1) {
            if out.len() >= MAX_ELEMENTS {
                return Err(DecodeError::new("too many results in one reply"));
            }
            let property = r.context_u32(2)?;
            let index = r.at_context(3).then(|| r.context_u32(3)).transpose()?;
            let value = if r.at_opening(5) {
                r.opening(5)?;
                let class = r.app_enumerated()?;
                let code = r.app_enumerated()?;
                r.closing(5)?;
                PropertyValue::Error { class, code }
            } else {
                PropertyValue::Values(r.values(4)?)
            };
            out.push(ReadResult { object, property: PropertyRef { property, index }, value });
        }
        r.closing(1)?;
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub struct CovNotification {
    pub process: u32,
    pub device: ObjectId,
    pub object: ObjectId,
    /// seconds left of the subscription
    pub remaining: u32,
    pub values: Vec<(PropertyRef, Vec<BacValue>)>,
}

impl CovNotification {
    /// The service data of a COV notification (confirmed and unconfirmed have the same).
    pub fn parse(data: &[u8]) -> Result<CovNotification> {
        let mut r = Reader::new(data);
        let process = r.context_u32(0)?;
        let device = r.context_object(1)?;
        let object = r.context_object(2)?;
        let remaining = r.context_u32(3)?;
        r.opening(4)?;
        let mut values = Vec::new();
        while !r.at_closing(4) {
            if values.len() >= 64 {
                return Err(DecodeError::new("too many properties in one notification"));
            }
            let property = r.context_u32(0)?;
            let index = r.at_context(1).then(|| r.context_u32(1)).transpose()?;
            let v = r.values(2)?;
            if r.at_context(3) {
                r.context(3)?; // priority
            }
            values.push((PropertyRef { property, index }, v));
        }
        r.closing(4)?;
        Ok(CovNotification { process, device, object, remaining, values })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.context_unsigned(0, u64::from(self.process));
        w.context_object(1, self.device);
        w.context_object(2, self.object);
        w.context_unsigned(3, u64::from(self.remaining));
        w.opening(4);
        for (p, values) in &self.values {
            w.context_unsigned(0, u64::from(p.property));
            if let Some(i) = p.index {
                w.context_unsigned(1, u64::from(i));
            }
            w.opening(2);
            for v in values {
                w.value(v);
            }
            w.closing(2);
        }
        w.closing(4);
        w.0
    }

    pub fn value(&self, property: u32) -> Option<&[BacValue]> {
        self.values.iter().find(|(p, _)| p.property == property && p.index.is_none()).map(|(_, v)| v.as_slice())
    }
}
