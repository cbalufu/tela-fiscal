# Tela's Rust code finds these by name, which R8 can't see.
-keep class zw.tela.Host { public *; }
-keep class zw.tela.KeystoreKey { public *; }
-keep class zw.tela.Native { native <methods>; }
