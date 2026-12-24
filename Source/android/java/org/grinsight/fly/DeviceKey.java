package org.grinsight.fly;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyPermanentlyInvalidatedException;
import android.security.keystore.KeyProperties;
import android.util.Log;
import java.io.File;
import java.io.IOException;
import java.security.GeneralSecurityException;
import java.security.Key;
import java.security.KeyStore;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;

/**
 * The device's key for the wallet's rollback guard. It is 32 random bytes
 * kept in the app's files only sealed under an AES key of the Android
 * Keystore; that key is made on the phone and does not leave it. The wallet
 * process wraps the guard's own key with it (over the key from the
 * password), so a profile copied to another phone, or put back from a copy
 * after the app's data was cleared, arrives without a guard that opens, and
 * the wallet says so.
 *
 * This is not a key of the wallet: no money can be spent with it, and it
 * alone opens nothing. It is read once at the start of the wallet process
 * and wiped here.
 */
final class DeviceKey {
    private static final String TAG = "grinsight";
    private static final String ALIAS = "fly-guard-v1";
    private static final String PROBE = "fly-guard-probe";

    private DeviceKey() {
    }

    /**
     * The key, made on first use; null when the Keystore cannot be used now.
     * A file that this phone's Keystore key does not open (another phone's
     * file, or the Keystore key is gone) is replaced by a new key: the old
     * one cannot be had back by anybody. An error that says nothing about
     * the file leaves everything as it is (DeviceKeyKeeper).
     */
    static byte[] load(File dir) {
        try {
            KeyStore store = KeyStore.getInstance("AndroidKeyStore");
            store.load(null);
            return DeviceKeyKeeper.load(dir, new AndroidVault(store));
        } catch (GeneralSecurityException | IOException | RuntimeException e) {
            // the class of the error only: nothing of the key is in it
            Log.w(TAG, "guard: the Keystore cannot be used: " + e.getClass().getSimpleName());
            return null;
        }
    }

    private static final class AndroidVault implements DeviceKeyKeeper.Vault {
        private final KeyStore store;

        AndroidVault(KeyStore store) {
            this.store = store;
        }

        @Override
        public SecretKey key() throws GeneralSecurityException {
            return find(ALIAS);
        }

        @Override
        public SecretKey makeKey() throws GeneralSecurityException {
            return generate(ALIAS);
        }

        @Override
        public boolean answers() throws GeneralSecurityException {
            generate(PROBE);
            boolean found = find(PROBE) != null;
            store.deleteEntry(PROBE);
            return found;
        }

        @Override
        public boolean isLost(GeneralSecurityException error) {
            return error instanceof KeyPermanentlyInvalidatedException;
        }

        @Override
        public void pause() {
            try {
                Thread.sleep(300);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        }

        @Override
        public void note(String text) {
            Log.i(TAG, text);
        }

        private SecretKey find(String alias) throws GeneralSecurityException {
            Key key = store.getKey(alias, null);
            return key instanceof SecretKey ? (SecretKey) key : null;
        }

        private static SecretKey generate(String alias) throws GeneralSecurityException {
            KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
            generator.init(new KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256)
                    .build());
            return generator.generateKey();
        }
    }
}
