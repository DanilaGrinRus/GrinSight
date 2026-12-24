package org.grinsight.fly;

import java.io.DataInputStream;
import java.io.EOFException;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.security.GeneralSecurityException;
import java.security.SecureRandom;
import java.util.Arrays;
import javax.crypto.AEADBadTagException;
import javax.crypto.Cipher;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * When the saved device key is opened, kept or replaced (see DeviceKey).
 * Apart from the Android Keystore, so that it is checked on a computer.
 *
 * Replacing the key makes the rollback guard of every wallet on the phone
 * foreign. The Keystore may answer "no such key" when it only failed to
 * look, so that answer alone never replaces anything.
 */
final class DeviceKeyKeeper {
    private static final String FILE = "device.key";
    private static final String CIPHER = "AES/GCM/NoPadding";

    /** What the keeper needs of the Android Keystore. */
    interface Vault {
        /** The sealing key, or null when the Keystore says there is none. */
        SecretKey key() throws GeneralSecurityException;

        /** A new sealing key in place of any earlier one. */
        SecretKey makeKey() throws GeneralSecurityException;

        /** Whether a throwaway key can be made and found again now. */
        boolean answers() throws GeneralSecurityException;

        /** Whether the error says that the key itself is lost for good. */
        boolean isLost(GeneralSecurityException error);

        /** A short wait before the Keystore is asked again. */
        void pause();

        void note(String text);
    }

    private DeviceKeyKeeper() {
    }

    /**
     * The key, made on first use. A saved file is replaced only when it
     * certainly cannot be opened any more; any other failure is thrown and
     * leaves the file and the Keystore as they are.
     */
    static byte[] load(File dir, Vault vault) throws GeneralSecurityException, IOException {
        File file = new File(dir, FILE);
        boolean saved = file.isFile();
        if (saved) {
            byte[] raw = read(file);
            if (DeviceKeyFile.iv(raw) != null) {
                SecretKey key = findKey(vault);
                byte[] kept = key == null ? null : open(vault, key, raw);
                if (kept != null) {
                    vault.note("guard: the device key is opened");
                    return kept;
                }
            }
        }
        byte[] made = make(dir, file, saved, vault);
        vault.note("guard: a device key is made");
        return made;
    }

    /** The sealing key; null only when it is certainly gone. */
    private static SecretKey findKey(Vault vault) throws GeneralSecurityException {
        SecretKey key = vault.key();
        if (key != null) return key;
        vault.pause();
        if (!vault.answers()) throw new GeneralSecurityException("the Keystore does not answer");
        // asked again only after the Keystore has shown that it finds keys
        return vault.key();
    }

    private static byte[] read(File file) throws IOException {
        byte[] raw = new byte[DeviceKeyFile.FILE_LEN];
        try (DataInputStream in = new DataInputStream(Files.newInputStream(file.toPath()))) {
            try {
                in.readFully(raw);
            } catch (EOFException malformed) {
                return new byte[0];
            }
            return in.read() == -1 ? raw : new byte[0];
        }
    }

    /** The key in the file, or null when this sealing key does not open it. */
    private static byte[] open(Vault vault, SecretKey key, byte[] raw) throws GeneralSecurityException {
        byte[] iv = DeviceKeyFile.iv(raw);
        byte[] sealed = DeviceKeyFile.sealed(raw);
        if (iv == null || sealed == null) return null;
        try {
            Cipher cipher = Cipher.getInstance(CIPHER);
            cipher.init(Cipher.DECRYPT_MODE, key, new GCMParameterSpec(DeviceKeyFile.TAG_LEN * 8, iv));
            byte[] plain = cipher.doFinal(sealed);
            if (plain.length != DeviceKeyFile.KEY_LEN) {
                Arrays.fill(plain, (byte) 0);
                return null;
            }
            return plain;
        } catch (AEADBadTagException e) {
            return null;
        } catch (GeneralSecurityException e) {
            if (vault.isLost(e)) return null;
            throw e;
        }
    }

    private static byte[] make(File dir, File file, boolean saved, Vault vault) throws GeneralSecurityException, IOException {
        SecretKey key = vault.makeKey();
        byte[] secret = new byte[DeviceKeyFile.KEY_LEN];
        new SecureRandom().nextBytes(secret);
        boolean done = false;
        try {
            Cipher cipher = Cipher.getInstance(CIPHER);
            cipher.init(Cipher.ENCRYPT_MODE, key);
            byte[] raw = DeviceKeyFile.join(cipher.getIV(), cipher.doFinal(secret));
            if (raw == null) throw new IOException("sealed key of an unexpected size");
            // the sealed key must open again before anything relies on it
            SecretKey found = vault.key();
            byte[] back = found == null ? null : open(vault, found, raw);
            boolean same = back != null && Arrays.equals(back, secret);
            if (back != null) Arrays.fill(back, (byte) 0);
            if (!same) throw new IOException("sealed key does not open");
            File tmp = new File(file.getPath() + ".tmp");
            try (FileOutputStream out = new FileOutputStream(tmp)) {
                out.write(raw);
                out.getFD().sync();
            }
            // A sealed file that did not open is set aside, not overwritten: it is
            // the only trace of the key the profile was bound to, and what to tell
            // the owner depends on whether it was there. Only now: a new key that
            // could not be made must not take the saved file away.
            if (saved) {
                File aside = new File(dir, FILE + ".unopened-" + System.currentTimeMillis());
                Files.move(file.toPath(), aside.toPath(), StandardCopyOption.ATOMIC_MOVE);
                vault.note("guard: the saved device key did not open and was set aside");
            }
            Files.move(tmp.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
            done = true;
            return secret;
        } finally {
            if (!done) Arrays.fill(secret, (byte) 0);
        }
    }
}
