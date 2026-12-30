plugins {
    id("com.android.application") version "9.5.3"
}

android {
    namespace = "zw.tela.check"
    compileSdk = 37

    defaultConfig {
        applicationId = "zw.tela.check"
        minSdk = 24
        targetSdk = 37
        versionCode = 1
        versionName = "1"
    }

    // Put there by build.sh.
    sourceSets["main"].jniLibs.directories.add("build/rust")
}
