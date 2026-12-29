## Refresh the icon in Add Widgets

If Add Widgets still shows the old nori icon after an upgrade and the Dock shows the
new one, close Add Widgets. With nori installed in Applications, run these commands
in Terminal to register just nori’s background widget helper again.

```sh
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f '/Applications/nori.app/Contents/Helpers/nori.app'
open -gj '/Applications/nori.app/Contents/Helpers/nori.app' --args --register
```

Reopen Add Widgets and search for nori. Its icon should now match the Dock.

## Update the app icon

Edit `Nori.icon` in Icon Composer. Keep the record opaque so it stays visible in Clear appearances. The app and its Widget Gallery helper both use `Assets.car`. Check it in alongside the source so Linux can package the same Mac icon without Xcode.

From the repository root on a Mac with Xcode 26 or later, run

```sh
out=$(mktemp -d)
xcrun actool --compile "$out" --platform macosx --minimum-deployment-target 11.0 \
  --target-device mac --app-icon Nori --output-partial-info-plist "$out/Info.plist" \
  macos/Nori.icon
cp "$out/Assets.car" macos/
```

The DMG and older systems still use the full set of icon sizes built from [nori-macos.png](../docs/brand/nori-macos.png). Keep that fallback when updating the catalog.
