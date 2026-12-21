# VTScada (Trihedral) and COPA-DATA zenon

**Verified:** not verified.

## VTScada

Use VTScada's OPC UA client driver with OpenTag's OPC UA endpoint ([index](index.md#connection-settings-that-apply-to-every-opc-ua-client)),
or its DNP3 driver against OpenTag's [DNP3 outstation](../northbound/dnp3-outstation.md) (utility sites), or Modbus TCP
against the [Modbus server](../northbound/modbus-server.md).

## zenon

Use zenon's OPC UA driver for general data, or its IEC 60870-5-104 driver against OpenTag's
[IEC 104 server](../northbound/iec104-server.md) in energy projects (set the common address and information object
addresses from the OpenTag point map). A DNP3 driver is available against the DNP3 outstation.
