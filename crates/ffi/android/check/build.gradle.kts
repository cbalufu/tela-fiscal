plugins {
    id("com.android.application")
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
}

dependencies {
    implementation(project(":tela"))
}
