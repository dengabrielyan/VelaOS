RustOS host file transfer
=========================

This file is packed from the host folder:

  vm/share/inbox/

To send a file into RustOS:
  1. Copy the regular file into that folder on the host.
  2. Restart the RustOS VM so vm/exchange.sh builds inbox.img.
  3. Open Exchange (the tray/Start application) and select Shared.
  4. Open the file from Shared. Files are imported read-only; EXE files are never
     launched automatically.

The folder is empty by default. You can send private test files there, but do not
put secrets in it: the packed image is available to the guest desktop.

Chrome note: copying ChromeSetup.exe or an offline MSI here transfers the file.
Running a full Chromium installer depends on unimplemented Windows APIs; if it
fails, record the first unsupported import/API so support can be added.
