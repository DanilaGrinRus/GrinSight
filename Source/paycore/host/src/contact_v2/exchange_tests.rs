use super::*;

#[test]
fn nostr_reply_is_tied_to_channel_request_and_recipient() -> Result<()> {
    let a = card(7)?;
    let b = card(8)?;
    let sent = Introduction::request(a.clone(), &b)?;
    let bytes = sent.encode()?;
    let request = Introduction::received(&bytes, &identity(8)?, a.channels().nostr, None)?;
    assert_eq!(request.encode()?, sent.encode()?);
    let mut book = Book::new(&identity(8)?);
    assert!(book.accept(&a, Evidence::Nostr(&sent), &[], false).is_err());
    book.accept(&a, Evidence::Nostr(&request), &[], false)?;
    assert!(Introduction::received(&bytes, &identity(9)?, a.channels().nostr, None).is_err());
    assert!(Introduction::received(&bytes, &identity(8)?, [99; 32], None).is_err());
    let reply = request.accept(b.clone())?;
    assert!(reply.accept(a.clone()).is_err());
    let bytes = reply.encode()?;
    let other = Introduction::request(a, &b)?;
    let receive = |bytes: &[u8], pending: Option<&Introduction>| {
        Introduction::received(bytes, &identity(7)?, b.channels().nostr, pending)
    };
    assert!(receive(&bytes, None).is_err());
    assert!(receive(&bytes, Some(&other)).is_err());
    assert_eq!(receive(&bytes, Some(&sent))?.encode()?, reply.encode()?);
    let mut longer = bytes;
    longer.push(0);
    assert!(receive(&longer, Some(&sent)).is_err());
    Ok(())
}

#[test]
fn glaux_message_from_borrowed_signer_is_not_reassigned() -> Result<()> {
    let p = profile(7);
    let sender = identity(7)?;
    let owner = identity(8)?;
    let mut claims = channels()?;
    let glaux =
        crate::glaux_transport::GlauxIdentity::from_profile_root(&p.root).map_err(|_| "glaux")?;
    let signer: Key = hex::decode(glaux.public())
        .map_err(|_| "key")?
        .try_into()
        .map_err(|_| "length")?;
    claims.signing = signer;
    let accepted = sender.issue(claims.clone(), Audience::Personal, 1, 0, |_| Ok(()))?;
    let copied = identity(9)?.issue(claims, Audience::Personal, 1, 0, |_| Ok(()))?;
    let bytes = GlauxData::encode(&p, &card(8)?, [3; 16], b"hello")?;
    assert_eq!(
        GlauxData::open(&bytes, &owner, &accepted, signer)?,
        ([3; 16], b"hello".as_slice())
    );
    assert!(GlauxData::open(&bytes, &owner, &copied, signer).is_err());
    assert!(GlauxData::open(&bytes, &owner, &accepted, [0; 32]).is_err());
    assert!(GlauxData::open(&bytes, &identity(9)?, &accepted, signer).is_err());
    for pos in [0, 3, 4, 5, 37, 69, 85, 89, 94] {
        let mut modified = bytes.clone();
        *modified.get_mut(pos).ok_or("fixture")? ^= 1;
        assert!(GlauxData::open(&modified, &owner, &accepted, signer).is_err());
    }
    Ok(())
}
