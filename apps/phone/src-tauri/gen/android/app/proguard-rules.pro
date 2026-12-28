# Add project specific ProGuard rules here.
# You can control the set of applied configuration files using the
# proguardFiles setting in build.gradle.
#
# For more details, see
#   http://developer.android.com/guide/developing/tools/proguard.html

# If your project uses WebView with JS, uncomment the following
# and specify the fully qualified class name to the JavaScript interface
# class:
#-keepclassmembers class fqcn.of.javascript.interface.for.webview {
#   public *;
#}

# Uncomment this to preserve the line number information for
# debugging stack traces.
#-keepattributes SourceFile,LineNumberTable

# If you keep the line number information, uncomment this to
# hide the original source file name.
#-renamesourcefileattribute SourceFile

# The background check: its class and method names are the JNI names in Rust.
-keep class io.github.densetsu152637.imperium.phone.ApprovalCheck { *; }

# Loaded by name from Rust (register_android_plugin), with arguments read by reflection.
-keep class io.github.densetsu152637.imperium.phone.TokenStore { *; }
-keep class io.github.densetsu152637.imperium.phone.SaveArgs { *; }
-keep class io.github.densetsu152637.imperium.phone.ComputerArgs { *; }
-keep class io.github.densetsu152637.imperium.phone.BackgroundCheck { *; }
-keep class io.github.densetsu152637.imperium.phone.SetArgs { *; }
# Started by the system, and holds the external function of the background check.
-keep class io.github.densetsu152637.imperium.phone.ApprovalJob { *; }
