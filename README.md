# NextSurveillance

**Turns an ordinary Synology NAS into a professional camera recorder. A free alternative to Synology Surveillance Station, with no camera licences to buy.**

No special DVA model needed: people, vehicles and pets are recognised on the CPU alone, or on the graphics unit built into Intel CPUs. Works on Xpenology too.

[Tiếng Việt](README.vi.md)

![Live view](images/live.jpg)

## What it does
Connect the IP cameras you already have, of any brand that speaks RTSP or ONVIF. NextSurveillance shows them live, records them to your NAS, recognises people, vehicles and pets, and lets you find the moment something happened. Everything stays on your NAS: no cloud, no online account, no Docker. For homes, shops and small offices.

## What it replaces
Synology Surveillance Station, on DSM 7.2 or later (x86_64).

| | Surveillance Station | NextSurveillance |
|---|---|---|
| Cameras | Two licences on most NAS models, every further camera needs one you buy | No licences: as many as your NAS can handle |
| Price | Licence for each extra camera | Free, at home and inside a company |
| Recognising people and vehicles on the NAS | Needs a DVA model | Any x86_64 NAS, on the CPU or its Intel GPU |
| Mobile app | DS cam | Coming soon; the browser on your phone until then |
| Faces, licence plates, PTZ, notifications | Yes, some of it depending on the model | Coming later |

## Which NAS it runs on
Any NAS with an **Intel or AMD CPU (x86_64)** and **DSM 7.2 or later**.

| | Examples | Recognition runs on |
|---|---|---|
| Synology with an Intel CPU and built-in graphics | DS224+, DS423+, DS220+, DS420+, DS720+, DS920+, DVA1622 | Intel GPU, or CPU |
| Synology with an AMD CPU, or Intel without graphics | DS723+, DS923+, DS1522+, DS1621+, DS1821+ | CPU |
| DVA3221 | | CPU, or the Intel GPU with the [separate driver](https://github.com/tiennguyenanh/dsm-intel-gpu) (test release) |
| Xpenology | Your own PC or server | CPU, or Intel GPU (generations 5 to 10) when the DSM you chose has the i915 driver |
| NAS with an ARM CPU | DS124, DS223, DS223j, DS423 | Cannot be installed |

How many cameras fit depends on the CPU. When it is slow, the app changes to a lighter model by itself. So far it has been tested on a DVA3221 system with an Intel Core i5; if you run it on another model, please tell us in Issues how it went.

## Features
| | |
|---|---|
| **Live view** | 1, 4, 8 or 16 cameras on one screen, with sound and full screen. WebRTC for a short delay, HLS when the network blocks it |
| **Recording** | Around the clock, only when something moves, only for people, vehicles or pets, or by hour and day of the week. The video is stored as the camera sends it, so it costs little CPU and loses no quality |
| **Smart detection** | People, cars, bikes and pets, with boxes and labels on live and recorded video. Runs on the CPU or on the Intel GPU inside it. No subscription |
| **It learns, camera by camera** | Press Correct or fix the kind of an event, and that camera makes fewer of the same mistakes. [How it works](#it-learns-from-your-answers) |
| **Areas to watch** | Draw on the picture where detection should look |
| **Events** | A list with pictures. Filter by camera, kind and day, and one click plays the moment |
| **Playback** | Hourly timeline, next and previous event, change of speed, clips to download |
| **Storage** | Volume, folder and limit (days or GB) for each camera. Old recordings are removed by themselves, and existing ones move along when you change the place |
| **Finding cameras** | Searches the network (ONVIF) and fills in the addresses. Also takes RTSP, RTMP, SRT, WHEP, HLS and MPEG-TS over UDP, in H.264 or H.265 |
| **Security** | Runs without administrator rights, limits wrong passwords, never shows camera passwords again, sends nothing to the Internet |
| **Watching from outside** | By VPN, or your own domain through DSM's reverse proxy |
| **Languages** | 10 included, and you can add or correct one inside the app |
| **Phone browser** | All pages fit small screens |

![Events](images/events.jpg)

![Playback](images/playback.jpg)

## It learns from your answers
Every camera sees something different: a cat close to the lens, washing on a line, a toy car in the yard. So each camera learns on its own, from what you tell it.

1. Open an event and press **Correct**, or choose what it really was: person, bike, car, pet, or **Nothing there**. The app also shows a few pictures it is unsure about; you may skip them.
2. After at least two answers that agree, that camera adjusts itself:
   - it tells people and pets apart better in its own view
   - it stops reporting the same mistake in the same place, such as a coat on a hook taken for a person. Somebody who walks up to that place from elsewhere is still reported
3. The correction also shows in the list of events.

One wrong tap changes nothing, and a limit is not moved when that would lose a person you had confirmed. You can take back what a camera has learned with **Forget what was learned**. Answers stay on your NAS and are not sent anywhere.

What it does not do: it does not retrain the recognition model, learn new kinds of objects or recognise who somebody is.

## Coming later
- **Mobile app** (next)
- Notifications on your phone when somebody is there
- Moving cameras (PTZ)
- Several users with their own rights
- Recognising faces and licence plates
- NVIDIA cards, with a newer driver (550) for DVA3221 systems

There are no dates yet. Tell us in Issues what you need most.

## Install
1. Download the `.spk` from Releases.
2. DSM: Package Center → Manual Install, and choose the file.
3. Open NextSurveillance from the DSM menu, or `http://<NAS address>:5678`. Set a password and add your cameras.

Recordings are kept in the shared folder `NextSurveillance`. Removing the package leaves them there.

## Phones
<img src="images/phone.jpg" width="240" alt="On a phone">

**The mobile app is coming soon.** Until then, use the browser on your phone; the pages fit small screens. Synology's DS cam is not supported.
When an iPhone is in Low Power Mode, Safari starts no video by itself: tap the screen once and all cameras play.

## Ports and watching from outside
On its first start the app looks for six free ports in a row, beginning with 5678. Settings → Ports and domain changes them. The first port is the web page (TCP), the fifth is WebRTC live video (UDP and TCP). The others listen only inside the NAS.

The page uses plain HTTP, so do not open it to the Internet directly. Use a **VPN** (Tailscale, WireGuard), or a **subdomain through DSM's reverse proxy**: Control Panel → Login Portal → Advanced → Reverse Proxy, from HTTPS port 443 of your domain to HTTP `localhost` and the port of the app. Set the password from your home network first. A subfolder of a domain does not work.

## Security
- Runs as its own user, without administrator rights. It sends nothing to the Internet.
- After 8 wrong passwords within 5 minutes an address has to wait. The first password can only be set from the local network.
- Camera passwords are kept in a file only the package can read. They are not shown again and not written to the log. They are sent only to the camera itself.

Found a hole? Please report it privately: Security → Report a vulnerability.

## Detection
- The Intel GPU (generations 5 to 10) is used when DSM has the i915 driver. DVA3221 and Xpenology on denverton need a [separate driver](https://github.com/tiennguyenanh/dsm-intel-gpu), which is a test release; without it they use the CPU.
- Give each camera's **substream** as well. Without it only key frames are looked at.
- Boxes: green = resting, red = moving, dashed yellow = movement that is not explained yet. Boxes and labels can be switched off.
- Parked cars are not reported. An area to watch can be drawn for each camera.
- Known limits: people who are bent over, mostly hidden, or seen from straight above may be missed.

## Languages
Tiếng Việt, English, 简体中文, 繁體中文, 日本語, 한국어, Deutsch, Français, Español, Português (Brasil).

All except Vietnamese and English are **machine translations that no native speaker has checked yet**. Corrections are welcome: edit the files in `web/lang`, or change a language inside the app under Settings → Language.

## Contributing
Reports, translations and code are welcome. `CONTRIBUTING.md` says how, and how to build the package yourself.

## Licence
By Tien Nguyen. The source is available under **FSL-1.1-ALv2** (Functional Source License); the full text is in `LICENSE`. In short, and not in place of it:

- **You may** use it free of charge at home and inside a company, change it, share it free of charge with this licence, and be paid for installing or supporting it for its users.
- **You may not** resell it, or build it into a commercial product or service that does something similar.
- Each version becomes Apache-2.0 two years after its release.
- For anything else, contact the author on GitHub.

Where the pictures on this page come from: `images/SOURCES.md`. The components of others keep their own licences, see `licenses`. Not affiliated with Synology Inc.
