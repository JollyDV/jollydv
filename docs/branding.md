# Branding the sign-in page

The sign-in page shows a logo. To replace the default with your own, install a PNG at
`/etc/jdv/branding/logo.png`:

```sh
sudo install -o root -g root -m 0644 logo.png /etc/jdv/branding/logo.png
```

The file must be root-owned, mode 0644, and a regular file (no symlink).

## The image

- PNG only.
- 480×160 px is recommended. The page shows the logo in a 240×80 CSS px box, so 480×160 is 2× for HiDPI
  screens. Other shapes are scaled to fit the box, uncropped.
- Use a transparent background: the logo sits on a white card.
- At most 256 KiB and 2048 px on a side.
- The logo is public before sign-in, so put nothing confidential in it.

## Applying it

jdvd reads the file at start. Once `jdv session list` is empty, run:

```sh
sudo systemctl restart jdvd
```

Restarting ends every session, so wait until the list is empty.

If jdvd refuses the file, the default logo stays and a warning goes to the journal:
`journalctl -u jdvd`.

The package ships `/etc/jdv/branding/` empty and does not manage your file, so it survives upgrade, remove
and purge.
