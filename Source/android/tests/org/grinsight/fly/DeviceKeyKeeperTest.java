package org.grinsight.fly;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.security.GeneralSecurityException;
import java.util.Arrays;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;

/** Offline contract: a Keystore that fails for a while never costs the owner the device key. */
public final class DeviceKeyKeeperTest implements DeviceKeyKeeper.Vault {
    private SecretKey stored;
    /** How many more times the Keystore says "no such key" although it has it. */
    private int blind;
    private boolean answers = true, canMake = true;
    private int made;

    private static void check(boolean ok, String what) {
        if (!ok) throw new AssertionError(what);
    }

    public SecretKey key() {
        if (blind > 0) {
            blind--;
            return null;
        }
        return stored;
    }

    public SecretKey makeKey() throws GeneralSecurityException {
        if (!canMake) throw new GeneralSecurityException("busy");
        KeyGenerator generator = KeyGenerator.getInstance("AES");
        generator.init(256);
        stored = generator.generateKey();
        made++;
        return stored;
    }

    public boolean answers() { return answers; }
    public boolean isLost(GeneralSecurityException error) { return false; }
    public void pause() { }
    public void note(String text) { }

    private boolean refuses(File dir) throws IOException {
        try {
            DeviceKeyKeeper.load(dir, this);
            return false;
        } catch (GeneralSecurityException expected) {
            return true;
        }
    }

    private static File[] aside(File dir) {
        return dir.listFiles((where, name) -> name.startsWith("device.key.unopened-"));
    }

    public static void main(String[] args) throws Exception {
        File dir = Files.createTempDirectory("grinsight-device-key").toFile();
        try {
            run(dir);
        } finally {
            for (File file : dir.listFiles()) file.delete();
            dir.delete();
        }
        System.out.println("the device key outlives a failing Keystore: passed");
    }

    private static void run(File dir) throws Exception {
        File file = new File(dir, "device.key");
        DeviceKeyKeeperTest vault = new DeviceKeyKeeperTest();
        byte[] secret = DeviceKeyKeeper.load(dir, vault);
        byte[] saved = Files.readAllBytes(file.toPath());
        check(vault.made == 1 && Arrays.equals(DeviceKeyKeeper.load(dir, vault), secret), "made once, then opened");

        // one false "no such key": asked again
        vault.blind = 1;
        check(Arrays.equals(DeviceKeyKeeper.load(dir, vault), secret) && vault.made == 1, "a passing failure");

        // the Keystore does not answer at all: nothing is touched, and the next start opens the key
        vault.blind = 1;
        vault.answers = false;
        check(vault.refuses(dir), "no key while the Keystore does not answer");
        check(vault.made == 1 && aside(dir).length == 0 && Arrays.equals(Files.readAllBytes(file.toPath()), saved), "nothing is replaced");
        vault.answers = true;
        check(Arrays.equals(DeviceKeyKeeper.load(dir, vault), secret), "the key is back with the Keystore");

        // the sealing key is gone, but a new one cannot be made: the file stays
        SecretKey good = vault.stored;
        vault.stored = null;
        vault.canMake = false;
        check(vault.refuses(dir), "no key while none can be made");
        check(aside(dir).length == 0 && Arrays.equals(Files.readAllBytes(file.toPath()), saved), "the saved file stays in its place");
        vault.stored = good;
        check(Arrays.equals(DeviceKeyKeeper.load(dir, vault), secret), "and still opens");

        // gone for good, as after the app's data came from another phone: replaced, the old file kept aside
        vault.stored = null;
        vault.canMake = true;
        byte[] next = DeviceKeyKeeper.load(dir, vault);
        check(!Arrays.equals(next, secret) && aside(dir).length == 1, "a key that is gone is replaced");
        check(Arrays.equals(Files.readAllBytes(aside(dir)[0].toPath()), saved), "the old file is set aside whole");
        check(Arrays.equals(DeviceKeyKeeper.load(dir, vault), next), "the new key opens");

        // another phone's file, and a damaged one
        for (byte[] foreign : new byte[][] {saved, new byte[7]}) {
            for (File old : aside(dir)) old.delete();
            Files.write(file.toPath(), foreign);
            int before = vault.made;
            byte[] own = DeviceKeyKeeper.load(dir, vault);
            check(vault.made == before + 1 && aside(dir).length == 1, "a file that cannot open is replaced");
            check(Arrays.equals(DeviceKeyKeeper.load(dir, vault), own), "and its replacement opens");
        }
    }
}
