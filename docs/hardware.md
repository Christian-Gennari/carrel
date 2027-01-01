# Laptops that run Carrel

Any 64-bit x86 laptop with Intel or AMD graphics can start Carrel from a USB
stick without changing its disk, so the quickest test is to try it
([install guide](install.md)).

## Reports

| Laptop | Image | What works | Notes |
|---|---|---|---|
| Intel MacBook Air 13-inch, 2011 (MacBookAir4,2) | Mac | Starts, editor, graphics, Wi-Fi | The standard image stops at a black screen |

There are few reports so far. To add yours, open an
[issue](https://github.com/Christian-Gennari/carrel/issues/new) with the model,
the Carrel version, and what works of: start, Wi-Fi, sound keys and brightness
keys, closing the lid, and battery level.

## Netbooks and other small, old laptops

What counts is the processor. Carrel needs a **64-bit** one, also when the
laptop came with 32-bit Windows.

| Processor | Carrel |
|---|---|
| Intel Atom N450, N455, N470, N550, N570, N2600, N2800 | 64-bit: can start Carrel (N2600 and N2800 graphics are slow) |
| Intel Atom N270, N280, Z520, Z530 | 32-bit only: cannot run Carrel |
| Intel Celeron M, Pentium M, Core Solo, Core Duo (not Core **2** Duo) | 32-bit only: cannot run Carrel |
| Intel Core 2 Duo and newer; AMD Athlon 64 and newer | 64-bit: can start Carrel |

### Why there is no 32-bit image

Debian 13, the system under Carrel, no longer has a 32-bit PC kernel or
installer. A 32-bit Carrel would need a second base system, a second set of
boot files without Secure Boot, and its own security updates. That work would
take time from the one system that most laptops can run, so it is not planned.
