//! What the caller has to have, or gets.

pub struct Alpha;
pub struct Beta;

pub fn take_alpha(_: Alpha, x: i32) -> i32 {
    let a = x.wrapping_mul(3).wrapping_add(1);
    if a > 10 { a - 5 } else { a + 5 }
}

pub fn take_beta(_: Beta, x: i32) -> i32 {
    let a = x.wrapping_mul(3).wrapping_add(1);
    if a > 10 { a - 5 } else { a + 5 }
}

pub fn first_of_two([x, ..]: [i32; 2]) -> i32 {
    let a = x.wrapping_mul(7).wrapping_add(2);
    if a > 20 { a - 9 } else { a + 9 }
}

pub fn first_of_three([x, ..]: [i32; 3]) -> i32 {
    let a = x.wrapping_mul(7).wrapping_add(2);
    if a > 20 { a - 9 } else { a + 9 }
}

pub async fn serve_alpha(n: u32) -> Result<(), Alpha> {
    let mut k = n;
    loop {
        k = k.wrapping_add(1);
        if k % 10 == 0 {
            std::future::ready(()).await;
        }
    }
}

pub async fn serve_beta(n: u32) -> Result<(), Beta> {
    let mut k = n;
    loop {
        k = k.wrapping_add(1);
        if k % 10 == 0 {
            std::future::ready(()).await;
        }
    }
}

pub fn checked(a: i32, b: i32) -> i32 {
    let sum = a.wrapping_add(b).wrapping_mul(3);
    assert!(sum > 0);
    sum + a
}

#[track_caller]
pub fn checked_for_caller(a: i32, b: i32) -> i32 {
    let sum = a.wrapping_add(b).wrapping_mul(3);
    assert!(sum > 0);
    sum + a
}

// The types differ below many others.
type Deep<T> = Option<Option<Option<Option<T>>>>;
pub fn wide_u8(value: Deep<Deep<Deep<Option<u8>>>>) -> usize {
    let size = std::mem::size_of_val(&value);
    if size > 3 { size * 2 } else { size + 5 }
}
pub fn wide_u16(value: Deep<Deep<Deep<Option<u16>>>>) -> usize {
    let size = std::mem::size_of_val(&value);
    if size > 3 { size * 2 } else { size + 5 }
}
