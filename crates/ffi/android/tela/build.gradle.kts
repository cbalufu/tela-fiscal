plugins {
    id("com.android.library")
}

android {
    namespace = "zw.tela"
    compileSdk = 37

    defaultConfig {
        minSdk = 24
        consumerProguardFiles("consumer-rules.pro")
    }

    // Put there by build.sh.
    sourceSets["main"].jniLibs.directories.add("build/rust")
}

kotlin {
    explicitApi()
}
