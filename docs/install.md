# Install Carrel OS

This guide takes you from a downloaded file to the Carrel editor. It assumes
you have never flashed a USB stick or used a boot menu before.

## Before you start

Carrel OS comes as one **image**: a complete copy of a disk that contains the
whole operating system, Debian Linux and every program. You do not install
Debian or Linux yourself, and you do not need to change Secure Boot settings
on a PC.

To make the USB stick, you **flash** the image: this writes the whole image
exactly as it is onto the stick.

There are two ways to start Carrel after you flash the USB stick:

- **Start Carrel** runs Carrel from the USB stick and saves your writing there.
  It leaves the laptop's internal disk completely untouched.
- **Install Carrel** copies Carrel to an internal disk of your choice. **It
  erases that disk**, including any other operating system and all files on
  it. You must type `ERASE` to confirm.

> **Before you begin:**
>
> - Flashing erases everything on the USB stick.
> - **Install Carrel** erases the internal disk you choose. Back up anything
>   important first.
> - On a PC, **Secure Boot can stay on** with the standard PC image.

### What you need

- A 64-bit x86 laptop with at least 1 GB of RAM (2 GB is comfortable) and Intel or
  AMD graphics. If you plan to install Carrel, the internal disk needs at least 16 GB.
- A USB stick of **8 GB or more**. Everything on it will be erased.
- A computer running Windows, macOS or Linux to make the USB stick. This can
  be the laptop you want to run Carrel on; just flash the stick first, then
  shut down and start from it.
- An internet connection to download the image.

Supported models and MacBook Air details are in
[spec/04-hardware.md](../spec/04-hardware.md).

## 1. Download the image

Download Carrel from [carrel.nostos.page](https://carrel.nostos.page) or from
[GitHub Releases](https://github.com/Christian-Gennari/carrel/releases).

Choose the right file:

- **Most PCs:** `carrel-<version>.img.xz`
- **Intel MacBook Air (2011–2017, experimental):**
  `carrel-<version>-mac.img.xz`

Do not use the Mac image on a PC. The Mac image starts through a different boot
path and does **not** use Secure Boot.

Download the matching `.sha256` file too. It contains the checksum of the
image, so you can check that the download finished without errors. The `.asc`
file is the release signature; [image/README.md](../image/README.md#verify-a-download)
has the full verification steps.

Compare the checksum:

- **Windows (PowerShell):**
  ```powershell
  Get-FileHash .\carrel-<version>.img.xz -Algorithm SHA256
  ```
- **macOS (Terminal):**
  ```sh
  shasum -a 256 carrel-<version>.img.xz
  ```
- **Linux (Terminal):**
  ```sh
  sha256sum -c carrel-<version>.img.xz.sha256
  ```

The result must match the value in the `.sha256` file.

## 2. Flash the USB stick

> **Warning:** Flashing erases everything on the USB stick. Check that you
> selected the USB stick and not an internal disk or another drive.

Use one of the methods below for your computer. Do not use balenaEtcher: it has
failed to write this image to USB sticks (it worked only on an SD card), and
version 2.14 fails on this image everywhere. A failed flash with balenaEtcher
does not mean the stick is broken; flash it again with Rufus, Fedora Media
Writer or `dd`.

### Windows: Rufus

1. Download and open [Rufus](https://rufus.ie/).
2. Under **Device**, choose your USB stick.
3. Under **Boot selection**, choose **Disk or ISO image**, then click
   **SELECT** and open `carrel-<version>.img.xz`.
4. Click **START**. If Rufus asks how to write the image, choose **DD Image
   mode**, not ISO Image mode.
5. Confirm that the warning names your USB stick, then wait for Rufus to
   finish.

**DD Image mode** writes the image byte for byte, including its partition
layout and boot files. Carrel needs this.

Check these three things in the Rufus window before you click **OK** on the
warning: **Device** names your USB stick, **Boot selection** shows the Carrel
file, and **DD Image mode** is chosen.

### Windows, macOS or Linux: Fedora Media Writer

1. Install and open
   [Fedora Media Writer](https://fedoraproject.org/workstation/download).
2. Choose the option to write a custom image (**Custom image…** or **Select
   image** depending on the version), then open
   `carrel-<version>.img.xz`.
3. Choose your USB stick.
4. Start writing and wait until it finishes.

Before you click **Write**, check that the window names the Carrel file and
your USB stick.

### Linux: the terminal

Find your USB stick's device name first. Run:

```sh
lsblk -d -o NAME,SIZE,MODEL
```

Look for your stick by its size and model. It is usually something like
`/dev/sdb`. Use the **whole disk** (`/dev/sdX`), not a partition such as
`/dev/sdX1`.

Then write the image:

```sh
xz -dc carrel-<version>.img.xz | sudo dd of=/dev/sdX bs=4M status=progress conv=fsync
```

Replace `/dev/sdX` with your USB stick's device name. If you type the wrong
device name, you can erase the wrong disk.

For example, in this list the USB stick is `sdb`, because its size and model
match the stick. `nvme0n1` is the computer's own disk; never write to it:

```
NAME      SIZE MODEL
sdb      28.7G Ultra Fit
nvme0n1 476.9G SAMSUNG MZVLB512
```

When flashing is done, unplug the USB stick and plug it in again if you want
to check that the computer sees it. The stick may look "empty" or show a small
partition; that is normal. The image is written in a form Windows and macOS
cannot read as ordinary files.

## 3. Boot from the USB stick

The **boot menu** is a small list built into the laptop. It appears only for
this start and lets you choose which disk or USB drive to start from. It does
not change any settings on the laptop.

1. Shut the laptop down completely.
2. Plug the flashed USB stick into a USB port.
3. Turn the laptop on and immediately press the boot-menu key for your brand
   (see the table below). Tap it repeatedly, or hold it while pressing power
   if your brand says so.
4. In the boot menu, choose the USB stick. It may appear as **USB Storage
   Device**, **USB HDD**, **UEFI: <stick name>**, **EFI USB Device**, or by the
   stick's brand name. Choose the entry that mentions USB or EFI/UEFI.
5. Press Enter.

If your laptop's function keys control volume or brightness by default, hold
**Fn** and press the key, for example **Fn+F12**.

### Boot-menu keys by brand

Start with the exact model when it is listed. Keys can vary within a brand, so
the manufacturer's documentation is the final word.

| Laptop / brand | Boot-menu key | Source |
|---|---|---|
| Lenovo ThinkPad X230, T430, X250, T450, T480, T14 Gen 1 | **F12** (or **Fn+F12**) | [Lenovo: select boot device](https://support.lenovo.com/us/en/solutions/ht104668) |
| Other Lenovo ThinkPads | **F12** (or **Fn+F12**); BIOS is **F1** | [Lenovo: select boot device](https://support.lenovo.com/us/en/solutions/ht104668), [Lenovo: enter BIOS](https://support.lenovo.com/us/en/products/laptops-and-netbooks/solutions/ht500222) |
| Lenovo IdeaPad and other Lenovo laptops | **F12** (or **Fn+F12**); BIOS is **F2** (or **Fn+F2**); some models have a small **Novo** button beside the power button | [Lenovo: select boot device](https://support.lenovo.com/us/en/solutions/ht104668) |
| Dell Latitude E7450 | **F12** (one-time boot menu); BIOS is **F2** | [Dell Latitude E7450 Owner's Manual: boot sequence](https://www.dell.com/support/manuals/en-us/latitude-e7450-ultrabook/late7450om-v2/boot-sequence?guid=guid-39ea0288-9174-49b6-aba2-37c542a11fc5&lang=en-us) |
| HP laptops | **Esc**, then **F9** (or **F9** directly) for Boot Device Options | [HP Support: Startup Menu and Secure Boot](https://support.hp.com/us-en/document/ish_6930187-6931079-16), [HP Support: Boot order in BIOS](https://support.hp.com/us-en/document/ish_3891464-2337914-16) |
| Acer laptops | **F12** (F12 Boot Menu; enable it in BIOS with **F2** if it does nothing) | [Acer: changing boot order](https://community.acer.com/en/kb/articles/12915-changing-boot-order), [Acer: enable F12 Boot Menu](https://community.acer.com/en/kb/articles/563-why-cant-i-get-the-f12-boot-menu-to-work-on-my-notebook-or-netbook) |
| ASUS laptops | Hold **Esc** while pressing the power button | [ASUS: boot from USB](https://www.asus.com/support/faq/1013017) |
| Toshiba / Dynabook laptops | **F12** (or **Fn+F12**); some models show the key on screen | [Dynabook: boot from CD-ROM, LAN or diskette](https://support.dynabook.com/support/viewContentDetail?soid=403623) |
| Microsoft Surface | Hold **Volume Down** while pressing the power button | [Microsoft: boot Surface from USB](https://support.microsoft.com/en-us/surface/boot-surface-from-a-usb-device-fe7a7323-8d1d-823d-be17-9aec89c4f9f5) |
| Intel MacBook Air (2011–2017) | Hold **Option (⌥)** at power-on, then choose **EFI Boot** | [Apple: Mac startup key combinations](https://support.apple.com/en-us/102603), [Apple: change your Mac startup disk](https://support.apple.com/guide/mac-help/change-your-mac-startup-disk-mchlp1034/mac) |

A boot menu is a plain list of disks. On a ThinkPad, for example, the USB
stick is the line that starts with **USB HDD:** and the stick's brand name.

## 4. The Carrel start menu

The screen stays dark for up to a minute while Carrel starts from the USB
stick. Then a screen titled **Carrel** appears. Use the arrow keys to move and **Enter** to choose between:

- **Start Carrel**: Carrel runs from the USB stick and saves your writing
  there. Your internal disk is not changed.
- **Install Carrel**: Carrel copies itself to an internal disk and erases that
  disk.

![The first screen: Start Carrel and Install Carrel](images/install-menu.png)

### Run from the USB stick (Start Carrel)

1. Choose **Start Carrel** and press Enter.
2. Continue to [First start](#5-first-start).

Carrel starts from the USB stick and saves your writing on it. You can remove
the stick and return to the original system later; the internal disk is
unchanged.

### Install to the internal disk (Install Carrel)

1. Choose **Install Carrel** and press Enter.
2. Choose the disk to install on and press Enter. Each disk shows its name, its
   size and what is on it now.

   ![The list of internal disks](images/install-disk.png)

3. Type `ERASE` in capital letters and press Enter. Nothing is written until
   you do. Press Esc to go back.

   ![The question that asks you to type ERASE](images/install-erase.png)

4. Wait while Carrel copies itself. A line shows how far it is. Keep the
   laptop plugged in and leave the USB stick where it is.
5. When **Carrel is installed** appears, take the USB stick out and press Enter
   to restart.

   ![Carrel is installed](images/install-done.png)

The installer checks the disk before it writes. It stops if the internal disk
is smaller than 8 GB or smaller than the USB stick it is copying from. Use a
USB stick no larger than your internal disk, and at least 16 GB of internal
storage for a comfortable install.

On a computer where Carrel cannot use the graphics, the same questions appear
as plain text screens. The steps are the same.

## 5. First start

Carrel opens with no login and no password.

1. The first screen is titled **Welcome to Carrel**. It shows **Language**,
   **Keyboard** and **Time zone**, already filled in from the image's defaults
   or the laptop's settings.
   - To change one, move up or down to it, press Enter, choose a value in the
     list and press Enter again.
   - When you are happy with all three, move to **Start writing** and press
     Enter.
2. The next screen asks **Connect sync?** with four choices: **Not now**,
   **Nostos**, **Self-hosted server** and **Google Drive**. **Not now** is
   selected; press Enter to skip sync for now, or choose a service to set it
   up. You can connect sync later in Settings.
3. The editor opens with an empty page and one quiet line: **Start writing.
   Ctrl+K for everything else.** You are ready to write.

![Welcome to Carrel, with Language, Keyboard, Time zone and Start writing](images/first-welcome.png)

![Connect sync?, with Not now selected](images/first-sync.png)

## It did not boot

### The laptop starts its usual system, or the USB stick is not in the boot menu

- Check that the USB stick is plugged in before you press the power button.
- Try the boot-menu key again, tapping it repeatedly as soon as the laptop
  powers on. If a key does nothing, try **Fn** with it. On HP, press **Esc**
  first, then **F9**. On Acer, **F12** may be disabled: start the laptop with
  **F2**, enable **F12 Boot Menu**, save and exit, then try **F12** again.
- Unplug other USB devices and try a different USB port.
- On Windows, choose **Restart** instead of shutting down, or hold **Shift**
  while choosing **Shut down**, so Windows does a full shutdown. Then start and
  press the boot-menu key immediately.
- In the boot menu, choose the USB entry. It may be listed under a brand name,
  **UEFI: ...**, **USB Storage Device** or **USB HDD**. Do not choose Windows
  Boot Manager or the internal hard drive.
- Do not disable Secure Boot on a PC. The standard PC image boots with Secure
  Boot on. (The Mac image is the exception: it does not use Secure Boot and is
  only for Intel MacBook Air 2011–2017.)

### Flashing failed or the USB stick does not start

- Check the download with its `.sha256` file (see
  [Download the image](#1-download-the-image)). Download the image again if
  the checksum does not match.
- Flash the stick again with Rufus in **DD Image mode**, Fedora Media Writer,
  or the Linux `dd` command. Do not use balenaEtcher.
- In Rufus, make sure you chose **DD Image mode** when asked, not ISO Image
  mode. In Linux, make sure you wrote to the whole disk (`/dev/sdX`), not a
  partition (`/dev/sdX1`).
- Use a USB stick of 8 GB or more. Try another USB stick or port if the
  laptop still does not see it. A balenaEtcher failure does not mean the stick
  is broken.
- If the stick looks empty in Windows or macOS, that is normal for a raw disk
  image. Do not copy files onto it; flash it again if in doubt.

### Black screen on a Mac

- On an Intel MacBook Air (2011–2017), the standard PC image
  (`carrel-<version>.img.xz`) can reach the boot menu and then stop on a black
  screen. Flash the **Mac image** (`carrel-<version>-mac.img.xz`) instead.
- To start the Mac image, shut down the Mac, plug in the USB stick, hold
  **Option (⌥)** while pressing the power button, and choose **EFI Boot** from
  the Startup Manager.
- The Mac image does not use Secure Boot. Do not use it on a PC.
- If holding Option does nothing, the Mac may have a firmware password.
  Apple's [startup key combinations](https://support.apple.com/en-us/102603)
  page describes this; remove the firmware password before trying again.
- If the screen is still black, unplug other USB devices and try the other USB
  port. Make sure the stick was flashed with the Mac image, not the PC image.
