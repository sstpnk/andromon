plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}
android {
    namespace = "dev.andromon.client"
    compileSdk = 35
    defaultConfig {
        applicationId = "dev.andromon.client"
        minSdk = 23
        targetSdk = 35
        versionCode = 13
        versionName = "0.1.0"
    }
    signingConfigs {
        create("localRelease") {
            storeFile = file("../signing/release.jks")
            storePassword = System.getenv("ANDROMON_KEYSTORE_PASSWORD")
            keyAlias = "andromon"
            keyPassword = System.getenv("ANDROMON_KEYSTORE_PASSWORD")
        }
    }
    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            signingConfig = signingConfigs.getByName("localRelease")
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
        }
    }
    buildFeatures { buildConfig = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
}
dependencies {
    implementation(project(":core"))
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
}
