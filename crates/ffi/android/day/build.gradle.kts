plugins {
    id("com.android.application")
}

android {
    namespace = "zw.tela.day"
    compileSdk = 37

    defaultConfig {
        applicationId = "zw.tela.day"
        minSdk = 24
        targetSdk = 37
        versionCode = 3
        versionName = "3"
    }

    buildTypes {
        debug {
            // As apps are released: it shows whether the library's own rules for R8 are enough.
            isMinifyEnabled = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
        }
    }
}

dependencies {
    implementation(project(":tela"))
}
