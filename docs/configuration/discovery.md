# Finding devices

OpenTag can ask every address of a range "who are you?" and list the devices that answer. It is for the first day in a plant, when nobody
has a list of the PLCs. You name the range, OpenTag shows what is there, and you decide what to add.

- **What it finds:** devices that speak EtherNet/IP. These are Allen-Bradley controllers with an Ethernet port, drives, I/O blocks, and
  devices of other makers. A Modbus, S7 or MELSEC device cannot be found this way.
- **What it does to them:** nothing. It sends one question, which EtherNet/IP devices are expected to answer. It opens no connection, and no
  value is read or written.
- **What it does to your project:** nothing.
- **When it runs:** when somebody starts it, never by itself.

Show [the section for the plant's IT](#for-the-plants-it) to the people who own the network **before** the first search.

!!! warning "Tested with simulators only"
    No real device and no real switch has been asked yet. Old firmware may answer in another way or not at all. Which driver is proposed
    depends on the product name of the device, so check it before you add one.

## In the web UI

An administrator right-clicks a channel, or selects it and opens the Edit menu, and chooses **Discover devices…**. Where the project cannot
be changed the entry is grey and says why; for the other [roles](users.md) it is not there.

1. Type [the addresses to ask](#which-addresses-are-asked) and press **Search**. Both drivers in the list ask the same question and find the
   same devices. The window says how many addresses have been asked and how long the search takes at most. The list fills meanwhile.
2. Look through the list. A row has the address, the name and the firmware revision that the device gave, the [driver](../drivers/index.md) that
   can read it, and a name for the project, which you can change. Every device is ticked, except these two kinds:
    - *In the project as …*: a device of the project has this address already. You can tick it all the same, because behind one address there
      can be a second controller.
    - *This engine has no driver …*: this build could not read the device, so it cannot be added.

    To add only a few, first take away the tick in the head of the table. What is found later is then not ticked either.
3. Press **Add**. The ticked devices are added to the channel one after the other, without tags. If the engine refuses one, for example because its name is
   taken, it stops there with the reason at that row. The devices before it stay added; correct the row and press **Add** again.
4. *Set the slot of the controller if it is not 0* means: the module in front of a chassis has answered, and it does not say where the
   controller is. Set `slot` in **Edit device…**.
5. **Reload**, then add tags: **Browse tags…** lists those of a Logix controller.

**Closing the window does not end the search**, only **Cancel** does. The engine keeps the last search, whoever started it: open the window of that
channel again to see how far it is or what it found. It is gone when the next search starts, in whatever channel, and when the engine stops.
The start and the **Cancel** of a search go to the audit log ([more](#over-the-api)).

## From the command line

```bash
opentag-engine discover --driver ab_logix --range 192.0.2.0/28
```

```text
asking 14 addresses, 192.0.2.1 to 192.0.2.14, over UDP 44818; this takes up to 14 s
192.0.2.3        ab_logix  1769-L33ER/A LOGIX5333    32.11   serial 60C0FFEE
192.0.2.5        ab_logix  1756-EN2T/D               11.2    serial 00BEEF01  (check slot)
192.0.2.9        enip      PowerFlex 525             3.11    serial 00C0FFEE
14 addresses asked, 3 devices found
```

A line has the address, the [driver](../drivers/index.md) that can read the device, and the name, the firmware revision and the serial number that
the device gave. In brackets is what to look at when you add it:

| In brackets | Meaning |
|---|---|
| `check slot` | the module in front of a chassis has answered, and it does not say where the controller is. Set the parameter `slot` if that is not slot 0 |
| `micro800: true` | the driver needs this parameter for the device |
| `ab_pccc is not compiled in` | the device can be read with this driver, but this build does not have it (`opentag-engine drivers`) |

The command needs no project and no running engine. Like `read` and `identity` it asks for no account: everybody who can start programs on
the computer can use it. It also runs on the standby node of a [redundant pair](redundancy.md). It does not notice a second command that
runs at the same time, and then twice as many questions go out: run one search at a time.

| Option | Meaning |
|---|---|
| `--driver NAME` | `ab_logix` or `enip`. Both ask the same question and find the same devices. The other drivers cannot look for devices |
| `--range RANGE` | [the addresses to ask](#which-addresses-are-asked) |
| `--timeout-ms MS` | how long to wait for answers after each of the two rounds, 500 to 5000; 2500 when it is left out |
| `--json` | print JSON instead of the table |

The devices go to the standard output, everything else goes to the standard error. The exit code is 0 when the search came to its end, also when it found
nothing, 2 when it could not run or its result could not be written (a full disk, a program behind a `|` that has ended), and 130 when you
ended it with Ctrl-C.

With `--json` one document is printed at the end:

| Field | Meaning |
|---|---|
| `state` | `done`, or `cancelled` after Ctrl-C |
| `driver`, `range` | what you asked for |
| `addresses`, `asked` | how many addresses were to be asked, and how many were |
| `limit_reached` | `true` when the range has more than 256 addresses to ask: only the first 256 were taken |
| `devices` | in the order in which they answered, each with `host`, `port`, `driver`, `compiled_in` (`false`: this build does not have the driver), `params` (what the driver needs), `hint` (the parameter to check, or `null`) and `identity` (`vendor`, `product_name`, `product_code`, `device_type`, `revision`, `serial`) |

Add a device from the list as any other one, in the [web UI](../web-ui.md) or in `project.json`, then try it with **Test connection** or
[`opentag-engine read`](../commissioning/index.md).

## Over the API

The web UI uses the API for its search, and an administrator can use it directly, for a channel of the project:
[`POST /api/v1/channels/{channel}/discover`](../api/index.md#looking-for-devices). The engine does the search itself, so it goes on when you close the
connection or sign out, and it keeps the result until the next search starts or the engine stops. It does one search at a time, whatever the
channel. Every start goes to the audit log, with your name and the range, before the first question is sent: a node that keeps no audit log, or cannot
write it, does not look for devices. `DELETE` ends a search, and so does the stop of the engine. In a [redundant pair](redundancy.md)
only the active node looks for devices, and a search ends when its node is no longer the active one. What has ended does not go on by itself. The
log of the engine has a line for the start of each search (`discovery.started`) and one for its end (`discovery.completed`,
`discovery.cancelled` or `discovery.failed`), without the addresses that answered.

## Which addresses are asked

| You write | OpenTag asks |
|---|---|
| `192.168.1.0/24` | a network. `192.168.1.77/24` is the same one |
| `192.168.1.10-192.168.1.40` or `192.168.1.10-40` | from the first to the last |
| `192.168.1.12` | one address |
| `127.0.0.1:45001` | this computer, for a simulator. Only its own addresses (`127.x.x.x`) can have a port |

- **Private networks only:** 10.x.x.x, 172.16.x.x to 172.31.x.x, 192.168.x.x, 169.254.x.x and this computer, also the addresses that are
  reserved for examples, like those on this page. Every other range is refused, 100.64.x.x to 100.127.x.x too: those addresses belong to
  providers, and behind a mobile connection they can be the equipment of other people. Add a device with such an address by hand.
- **Left out:** the network and the broadcast address of a network, and every address that ends in `.0` or `.255`.
- **At most 256 addresses in one search.** Of a longer range the first 256 are asked, and OpenTag says so.
- **At most two questions to an address.** The second round asks only those that have not answered.
- **One question each 300 ms.** A network of 254 addresses takes up to 2 min 38 s. This cannot be changed: a faster search could make a switch shut
  the port of this computer (see ARP [below](#for-the-plants-it)).

## When a device is missing

**No answer does not prove that nobody is there.** Add the device by hand and use **Test connection** when you know its address.

- A firewall stops UDP 44818, or lets only TCP 44818 through. OpenTag reads the device over TCP, so that can work all the same.
- The device does not speak EtherNet/IP, or its EtherNet/IP is switched off.
- It is slow or busy: search again, or try a longer `--timeout-ms` on the command line.
- Its address ends in `.0` or `.255`, or is behind the first 256 of the range.
- The summary says *not every question could be sent*, with the reason the system gave: there is no way to that network, a firewall on this computer
  stops the question, or the address is a broadcast address of one of this computer's networks. The web UI says how many addresses could
  not be asked; over the API, `asked` is then less than `addresses`.

## For the plant's IT

OpenTag can look for EtherNet/IP devices in a range of addresses. It does so only when a person starts it: an administrator of OpenTag
in the web UI or over the API, or somebody who is signed in on a computer that has OpenTag, with the command line. It never does so by itself or on a schedule.

| | |
|---|---|
| What is sent | one UDP datagram with 24 bytes to port 44818: the EtherNet/IP command List Identity (0x0063). It carries the text `OpnTag` |
| From | the computer of the engine, or the one on which the command is started; any free UDP port |
| To | the addresses that were typed in, one after the other; at most 256 in a run; private networks only |
| How often | one each 300 ms, at most twice to an address; a run takes at most 3 minutes. The engine makes one run at a time. A command beside it, or a second command, has its own pace |
| What comes back | about 100 bytes from each EtherNet/IP device: maker, model, firmware, serial number |
| What it changes | nothing. No connection is opened, and no value is read or written |
| **ARP** | for addresses of its own network that nobody uses, the operating system sends ARP requests: up to **10 a second** for as long as the run takes (Linux; Windows was not measured). If a switch inspects ARP and limits it (Dynamic ARP Inspection at Cisco: 15 a second by default, then the port is shut), check the limit of the port of that computer before the first run, and never run two searches at once |
| Broadcasts | OpenTag sends none into its own networks. It cannot know how a network behind a router is divided: an address like `.63` can be a broadcast address there. A router with *directed broadcast* switched on makes a broadcast of it; it should be off |
| Recorded | a run in the web UI or over the API: who started it, when and for which range, in the audit log of OpenTag. A run from the command line is not recorded |

A monitoring system may report an "EtherNet/IP List Identity scan". Engineering tools for these devices send the same question. Agree on a
time with whoever watches the network before the first run.

Between networks, a firewall has to let UDP 44818 through from that computer, and the answers back. Reading the devices
later uses TCP 44818. If you do not want to open UDP, add the devices by hand.
