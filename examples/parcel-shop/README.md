# Parcel Shop

A small, self-contained Roblox shop for trying Braindead's Luau index. It uses
only Luau source and a Rojo project file, with no assets, packages or Studio
access needed to explore it.

## Layout

| Rojo instance                                  | File                                   | Role                                   |
| ---------------------------------------------- | -------------------------------------- | -------------------------------------- |
| `ReplicatedStorage.Shared.ItemCatalog`         | `src/shared/ItemCatalog.luau`          | Items and prices, shared               |
| `ServerScriptService.Server.Pricing`           | `src/server/Pricing.luau`              | Quotes, bulk discount, input checks    |
| `ServerScriptService.Server.ShopService`       | `src/server/ShopService.luau`          | Wallets, purchases, receipts           |
| `ServerScriptService.Server.Server`            | `src/server/Server.server.luau`        | `PurchaseParcel` and `ReceiptIssued`   |
| `ServerScriptService.Server.Hooks.AuditLog`    | `src/server/Hooks/AuditLog.luau`       | Loaded at runtime (dynamic `require`)  |
| `StarterPlayer.StarterPlayerScripts.Client`    | `src/client/ShopClient.client.luau`    | Buys a parcel, then fails on a crate   |
| `ServerScriptService.Tests`                    | `tests/`                               | Shop rules, run on server start        |

The require chain is `Server -> ShopService -> Pricing -> ItemCatalog`. The
last link crosses from the server into `ReplicatedStorage`. The client calls
the `PurchaseParcel` RemoteFunction and listens to the `ReceiptIssued`
RemoteEvent that the server creates.

A new wallet holds 100 coins. A freight crate costs 250, so the client's second
purchase fails with `insufficient_funds`. That is the expected error path.

## Explore with Braindead

Copy this folder somewhere outside the Braindead repository, then run:

```sh
braindead init
braindead index
braindead code --query ShopService
braindead graph --path src/server/Pricing.luau
braindead source --path src/server/Pricing.luau --line 18 --limit 6
```

## Try a regression

1. Save a note on the pricing rule:
   `braindead save --kind decision --title "Bulk discount rounds down" --text "5 small parcels cost 68" --path src/server/Pricing.luau`
2. Change `Pricing.BULK_DISCOUNT` to `0.2` and run `braindead index`.
3. `braindead code --path src/server/Pricing.luau` now marks the note as
   `changed`, and `braindead graph --path src/server/Pricing.luau` shows what
   depends on the file.
4. In Studio, sync with Rojo and start a playtest. `RunTests` reports the
   failing bulk purchase case.

Remove the `Tests` mapping from `default.project.json` before you ship a real
game built from this example.

## Repeat the regression

This example contains a sample project fix with zero votes and a
[declarative test](.braindead/tests.json). The server sets
`shared.ParcelShopTestsPassed` only after every case succeeds.
From the repository root, `lune run scripts/parcel-spec.luau` runs the
same assertions offline with a simulated Roblox module tree.
See [the full walkthrough](../../docs/regression.md) for a failing change,
the Renium workflow, and the difference between a local prediction and a
private run record. Work in a copy when experimenting.

### Automated offline check

From the repository root, run [the Parcel Shop check](../../scripts/test-parcel.py)
with Python 3.11+, Lune, `rustc` and a Braindead binary matching `Cargo.toml`.
It defaults to `target/debug/braindead` (`.exe` on Windows). Pass a different
binary as the first argument or use `--luau-only` for the assertions alone.

```sh
python scripts/test-parcel.py
```

In a temporary copy, Lune runs the actual Luau spec at prices 15, 16 and 15.
The middle run must fail with a total of 72 instead of 68. The real CLI selects
the affected test. Only a [simulated Renium executable](../../tests/fixtures/rbx_stub.rs)
is on its PATH. The check verifies that a simulated timeout preserves the
accepted baseline and an empty selection adds no evidence. Studio stays closed.
